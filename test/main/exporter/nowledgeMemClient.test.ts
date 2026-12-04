import { afterEach, describe, expect, it, vi } from 'vitest'
import { NowledgeMemClient } from '@/exporter/nowledgeMemClient'

describe('NowledgeMemClient settings', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('rejects non-HTTP draft endpoints before issuing a request', async () => {
    const settings = {
      get: vi.fn(() => undefined),
      set: vi.fn()
    }
    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)
    const client = new NowledgeMemClient(settings as never)

    const result = await client.testConnection({
      baseUrl: 'file:///private/config',
      apiKey: '',
      timeout: 12000
    })

    expect(result).toEqual({
      success: false,
      error: 'Nowledge Mem URL must use HTTP or HTTPS without embedded credentials'
    })
    expect(fetchMock).not.toHaveBeenCalled()
  })
})
