import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('fs/promises')
vi.unmock('node:fs/promises')
vi.unmock('path')
vi.unmock('node:path')

const electronMock = vi.hoisted(() => ({ userDataPath: '' }))
const axiosMock = vi.hoisted(() => vi.fn())

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn(() => electronMock.userDataPath)
  }
}))
vi.mock('axios', () => ({ default: axiosMock }))

import { cacheImage, resolveCachedImageDataUrl } from '@/platform/imageCache'
import { createHash } from 'node:crypto'
import { materializeNativeMedia, registerNativeMediaCache } from '@/platform/nativeMediaCache'

describe('imageCache', () => {
  const tempDirectories: string[] = []

  beforeEach(async () => {
    axiosMock.mockReset()
    vi.spyOn(console, 'error').mockImplementation(() => {})
    electronMock.userDataPath = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-image-cache-'))
    tempDirectories.push(electronMock.userDataPath)
    await fs.mkdir(path.join(electronMock.userDataPath, 'images'))
  })

  afterEach(async () => {
    registerNativeMediaCache(undefined)
    await Promise.all(
      tempDirectories
        .splice(0)
        .map((directory) => fs.rm(directory, { recursive: true, force: true }))
    )
    vi.mocked(console.error).mockRestore()
  })

  it('rebuilds a native media cache through its owner once and reads it offline', async () => {
    const bytes = Buffer.from('native image bytes')
    const source = 'imgcache://dim_mt_12345678-1234-1234-1234-123456789abc__image.png'
    const status = vi.fn(async () => ({
      state: 'succeeded',
      result: {
        files: [
          {
            name: 'image.png',
            bytes: bytes.length,
            sha256: createHash('sha256').update(bytes).digest('hex')
          }
        ]
      }
    }))
    const readChunk = vi.fn(async () => bytes)
    registerNativeMediaCache({ status, readChunk } as unknown as Parameters<
      typeof registerNativeMediaCache
    >[0])
    await Promise.all([materializeNativeMedia(source), materializeNativeMedia(source)])
    expect(status).toHaveBeenCalledTimes(1)
    expect(readChunk).toHaveBeenCalledTimes(1)
    registerNativeMediaCache(undefined)
    expect(await resolveCachedImageDataUrl(source)).toBe(
      `data:image/png;base64,${bytes.toString('base64')}`
    )
  })

  it('rejects changed native bytes and removes incomplete cache output', async () => {
    const source = 'imgcache://dim_mt_12345678-1234-1234-1234-123456789abc__image.png'
    registerNativeMediaCache({
      status: async () => ({
        state: 'succeeded',
        result: { files: [{ name: 'image.png', bytes: 3, sha256: 'a'.repeat(64) }] }
      }),
      readChunk: async () => Buffer.from('bad')
    } as unknown as Parameters<typeof registerNativeMediaCache>[0])
    await expect(materializeNativeMedia(source)).rejects.toThrow('integrity mismatch')
    expect(await fs.readdir(path.join(electronMock.userDataPath, 'images'))).toEqual([])
    await expect(
      materializeNativeMedia('imgcache://dim_mt_12345678-1234-1234-1234-123456789abc__../x')
    ).rejects.toThrow('Invalid native media reference')
  })

  it('blocks a public image redirect to a private-network address', async () => {
    const sourceUrl = 'https://8.8.8.8/generated.png'
    axiosMock.mockResolvedValueOnce({
      status: 302,
      headers: { location: 'http://127.0.0.1/private.png' },
      data: Buffer.alloc(0)
    })

    await expect(cacheImage(sourceUrl, { allowPrivateNetwork: false })).resolves.toBe(sourceUrl)

    expect(axiosMock).toHaveBeenCalledOnce()
    expect(axiosMock).toHaveBeenCalledWith(
      expect.objectContaining({
        proxy: false,
        httpAgent: false,
        httpsAgent: false,
        lookup: expect.any(Function)
      })
    )
  })

  it('blocks private-network DNS answers for remote image URLs', async () => {
    const sourceUrl = 'http://localhost/generated.png'
    axiosMock.mockImplementationOnce(
      ({
        lookup,
        url
      }: {
        lookup: (hostname: string, options: object, callback: (error: Error | null) => void) => void
        url: string
      }) =>
        new Promise((resolve, reject) => {
          lookup(new URL(url).hostname, {}, (error: Error | null) => {
            if (error) reject(error)
            else resolve({ status: 200, headers: { 'content-type': 'image/png' }, data: 'image' })
          })
        })
    )

    await expect(cacheImage(sourceUrl, { allowPrivateNetwork: false })).resolves.toBe(sourceUrl)
    await expect(fs.readdir(path.join(electronMock.userDataPath, 'images'))).resolves.toEqual([])
  })

  it.each(['http', 'HTTP'])(
    'caches %s URLs with bounded responses and supported MIME types',
    async (scheme) => {
      axiosMock.mockResolvedValueOnce({
        status: 200,
        headers: { 'content-type': 'image/avif' },
        data: Buffer.from('0000001866747970617669660000000061766966', 'hex')
      })

      const cached = await cacheImage(`${scheme}://127.0.0.1/generated.avif`, {
        allowPrivateNetwork: true
      })

      expect(cached).toMatch(/^imgcache:\/\/.+\.avif$/)
      expect(axiosMock).toHaveBeenCalledWith(
        expect.objectContaining({
          maxRedirects: 0,
          maxContentLength: 32 * 1024 * 1024,
          maxBodyLength: 32 * 1024 * 1024,
          signal: expect.any(AbortSignal)
        })
      )
      await expect(
        fs.readFile(
          path.join(electronMock.userDataPath, 'images', cached.slice('imgcache://'.length))
        )
      ).resolves.toEqual(Buffer.from('0000001866747970617669660000000061766966', 'hex'))
    }
  )
})
