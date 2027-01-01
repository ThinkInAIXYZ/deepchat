import { expect, test } from 'nsh/test'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import { createModelClient } from './ModelClient'

function createMockBridge(catalog: unknown): DeepchatBridge {
  return {
    invoke: (async () => ({ catalog })) as DeepchatBridge['invoke'],
    on: () => () => {}
  }
}

test('getDbProviderModels merges modelStatusMap and handles missing status map', async () => {
  const client = createModelClient(
    createMockBridge({
      providerModels: [],
      customModels: [],
      dbProviderModels: [
        { id: 'gpt-4o', name: 'GPT-4o', group: 'default', providerId: 'openai', enabled: false },
        {
          id: 'gpt-4o-mini',
          name: 'GPT-4o Mini',
          group: 'default',
          providerId: 'openai',
          enabled: false
        }
      ],
      modelStatusMap: { 'gpt-4o': true, 'gpt-4o-mini': false }
    })
  )

  const models = await client.getDbProviderModels('openai')
  expect(models.map((m) => [m.id, m.enabled])).toEqual([
    ['gpt-4o', true],
    ['gpt-4o-mini', false]
  ])

  const minimalClient = createModelClient(
    createMockBridge({
      dbProviderModels: [
        { id: 'fallback-only', name: 'Fallback', group: 'default', providerId: 'p' }
      ]
    })
  )
  expect(await minimalClient.getDbProviderModels('p')).toEqual([
    { id: 'fallback-only', name: 'Fallback', group: 'default', providerId: 'p' }
  ])
})

test('getProviderCatalog applies modelStatusMap across all model lists', async () => {
  const client = createModelClient(
    createMockBridge({
      providerModels: [
        { id: 'remote-1', name: 'Remote 1', group: 'default', providerId: 'openai', enabled: false }
      ],
      customModels: [
        {
          id: 'custom-1',
          name: 'Custom 1',
          group: 'custom',
          providerId: 'openai',
          enabled: true,
          isCustom: true
        }
      ],
      dbProviderModels: [
        { id: 'db-1', name: 'DB 1', group: 'default', providerId: 'openai', enabled: false }
      ],
      modelStatusMap: { 'remote-1': true, 'custom-1': false, 'db-1': true }
    })
  )

  const catalog = await client.getProviderCatalog('openai')
  expect(catalog.providerModels[0]?.enabled).toBe(true)
  expect(catalog.customModels[0]?.enabled).toBe(false)
  expect(catalog.dbProviderModels[0]?.enabled).toBe(true)
  expect(catalog.modelStatusMap).toEqual({ 'remote-1': true, 'custom-1': false, 'db-1': true })
})
