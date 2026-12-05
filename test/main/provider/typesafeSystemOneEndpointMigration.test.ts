import { describe, expect, it, vi } from 'vitest'
import type { LLM_PROVIDER } from '@shared/types/provider'

vi.mock('electron', async () => {
  const { createProviderMigrationElectron } = await import('./providerMigrationElectron')
  return createProviderMigrationElectron()
})

import { ProviderSettings } from '../../../src/main/provider/settings'

const createTypesafeProvider = (baseUrl: string): LLM_PROVIDER => ({
  id: 'typesafe',
  name: 'System One',
  apiType: 'jev',
  apiKey: 'sk-test',
  baseUrl,
  enable: true,
  websites: {
    official: '',
    apiKey: '',
    docs: '',
    models: '',
    defaultBaseUrl: ''
  }
})

const runMigration = (providers: LLM_PROVIDER[]) => {
  const setProviderById = vi.fn()
  const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
    getProviders: vi.fn(() => providers),
    setProviderById
  })

  ;(
    presenter as ProviderSettings & { migrateTypesafeSystemOneEndpoint: () => void }
  ).migrateTypesafeSystemOneEndpoint()

  return setProviderById
}

describe('migrateTypesafeSystemOneEndpoint', () => {
  it('rewrites the bare host a pre-change build persisted to the full endpoint', () => {
    const setProviderById = runMigration([createTypesafeProvider('https://api.typesafe.ai')])

    expect(setProviderById).toHaveBeenCalledWith('typesafe', {
      ...createTypesafeProvider('https://api.typesafe.ai/v1/systemone')
    })
  })

  it.each([' https://api.typesafe.ai ', 'https://api.typesafe.ai/', 'https://api.typesafe.ai///'])(
    'rewrites the legacy host stored as %s',
    (baseUrl) => {
      const setProviderById = runMigration([createTypesafeProvider(baseUrl)])

      expect(setProviderById).toHaveBeenCalledWith('typesafe', {
        ...createTypesafeProvider('https://api.typesafe.ai/v1/systemone')
      })
    }
  )

  it('leaves a configured endpoint and other providers untouched', () => {
    const setProviderById = runMigration([
      createTypesafeProvider('https://gateway.example.com/v1/systemone'),
      { ...createTypesafeProvider('https://api.typesafe.ai'), id: 'typesafe-copy' }
    ])

    expect(setProviderById).not.toHaveBeenCalled()
  })
})
