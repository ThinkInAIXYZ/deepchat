import { createHash } from 'node:crypto'
import { Readable } from 'node:stream'
import type { IncomingMessage } from 'node:http'
import { mkdtemp, readdir, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { parseBoundedJsonBody, parseBoundedJsonBytes, readBoundedRequestBody } from '@/cli/body'
import { CliRequestError } from '@/cli/errors'

const temporaryDirectories: string[] = []

function sha256(value: string): string {
  return createHash('sha256').update(value).digest('hex')
}

async function createTemporaryDirectory(): Promise<string> {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-body-'))
  temporaryDirectories.push(directory)
  return directory
}

function createRequest(
  chunks: Array<string | Buffer>,
  headers: Record<string, string> = {}
): IncomingMessage {
  const request = Readable.from(chunks)
  Object.defineProperties(request, {
    headers: { value: headers },
    headersDistinct: {
      value: Object.fromEntries(Object.entries(headers).map(([key, value]) => [key, [value]]))
    }
  })
  return request as IncomingMessage
}

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe('bounded CLI request bodies', () => {
  it('rejects cumulative overflow and removes a partial spill', async () => {
    const root = await createTemporaryDirectory()
    const tempDirectory = path.join(root, 'spill')
    const request = createRequest(['12345', '6789'])

    await expect(
      readBoundedRequestBody(request, {
        maxBytes: 8,
        memoryThresholdBytes: 4,
        tempDirectory,
        requireContentLength: false
      })
    ).rejects.toMatchObject<Partial<CliRequestError>>({ code: 'body_too_large', httpStatus: 413 })
    expect(await readdir(tempDirectory)).toEqual([])
  })

  it('requires an exact singular Content-Length for RPC requests', async () => {
    const root = await createTemporaryDirectory()
    const options = {
      maxBytes: 64,
      memoryThresholdBytes: 64,
      tempDirectory: path.join(root, 'spill'),
      requireContentLength: true
    }

    await expect(readBoundedRequestBody(createRequest(['{}']), options)).rejects.toMatchObject({
      code: 'invalid_request',
      httpStatus: 411
    })
    await expect(
      readBoundedRequestBody(createRequest(['{}'], { 'content-length': '3' }), options)
    ).rejects.toMatchObject({ code: 'invalid_request' })
  })

  it('rejects unsafe JSON keys and always releases the body', async () => {
    const cleanup = vi.fn(async () => undefined)

    await expect(
      parseBoundedJsonBody({
        kind: 'memory',
        bytes: Buffer.from('{"nested":{"__proto__":true}}'),
        size: 31,
        sha256: sha256('{"nested":{"__proto__":true}}'),
        cleanup
      })
    ).rejects.toMatchObject({ code: 'invalid_request' })
    expect(cleanup).toHaveBeenCalledOnce()
  })

  it('applies the same UTF-8 and shape limits to header JSON', () => {
    expect(parseBoundedJsonBytes(Buffer.from('{"value":42}'))).toEqual({ value: 42 })
    expect(() => parseBoundedJsonBytes(Buffer.from([0xc3, 0x28]))).toThrowError(
      expect.objectContaining({ code: 'invalid_request' })
    )
    expect(() => parseBoundedJsonBytes(Buffer.from('{"constructor":true}'))).toThrowError(
      expect.objectContaining({ code: 'invalid_request' })
    )
  })
})
