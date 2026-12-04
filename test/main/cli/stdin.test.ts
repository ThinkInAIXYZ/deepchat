import { Readable } from 'node:stream'
import { describe, expect, it } from 'vitest'
import { readBoundedUtf8Stdin } from '../../../src/cli/stdin'

describe('CLI standard input', () => {
  it('rejects malformed UTF-8', async () => {
    const input = Readable.from([Buffer.from([0xc3, 0x28])])

    await expect(
      readBoundedUtf8Stdin(input, new AbortController().signal, 8)
    ).rejects.toMatchObject({ code: 'invalid_request', exitCode: 2 })
  })
})
