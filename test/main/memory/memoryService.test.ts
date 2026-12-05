import { describe, expect, it } from 'vitest'

import { enabledConfig, makePresenter } from './support/memoryFakes'

describe('MemoryService facade', () => {
  it('keeps dispose idempotent at the facade boundary', async () => {
    const { presenter } = makePresenter(enabledConfig)

    await presenter.dispose()
    await expect(presenter.dispose()).resolves.toBeUndefined()
  })
})
