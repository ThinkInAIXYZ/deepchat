import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import type { OcrRuntimeStatus } from '@shared/contracts/routes/ocr.routes'
import { usePluginCatalogStore } from '@/stores/pluginCatalog'

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

const ocrStatus: OcrRuntimeStatus = {
  platform: 'darwin',
  arch: 'arm64',
  availability: {
    status: 'available',
    lightOcrVersion: '0.5.5',
    bundleId: 'ppocrv6-small-native-20260719.1'
  },
  process: null,
  cache: null
}

describe('pluginCatalogStore', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  it('keeps only the latest OCR refresh result and clears stale errors after recovery', () => {
    const store = usePluginCatalogStore()
    const staleRefresh = store.beginOcrRefresh()
    const currentRefresh = store.beginOcrRefresh()

    expect(store.replaceOcrStatus(ocrStatus, staleRefresh)).toBe(false)
    expect(store.markOcrStatusRefreshFailed(currentRefresh)).toBe(true)
    expect(store.ocrStatus).toBeNull()
    expect(store.ocrStatusHasError).toBe(true)

    const recoveryRefresh = store.beginOcrRefresh()
    expect(store.replaceOcrStatus(ocrStatus, recoveryRefresh)).toBe(true)
    expect(store.ocrStatus).toEqual(ocrStatus)
    expect(store.ocrStatusHasError).toBe(false)
  })
})
