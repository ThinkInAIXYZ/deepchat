import { describe, expect, it } from 'vitest'
import { ModelManager } from '@/provider/managers/modelManager'
import type { MODEL_META } from '@shared/types/provider'

describe('ModelManager model resolution', () => {
  it('rejects failed discovery instead of returning an empty catalog', async () => {
    const error = new Error('discovery unavailable')
    const manager = new ModelManager({
      providerSettings: { resolveEffectiveModels: (models: MODEL_META[]) => models } as never,
      getProviderInstance: () =>
        ({
          fetchModels: async (options?: { suppressErrors?: boolean }) => {
            if (options?.suppressErrors === false) throw error
            return []
          }
        }) as never
    })

    await expect(manager.getModelList('custom')).rejects.toBe(error)
  })
})
