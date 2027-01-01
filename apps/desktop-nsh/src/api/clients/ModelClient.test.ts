import type { DeepchatBridge } from '@shared/contracts/bridge'
import { expect, test } from 'nsh/test'
import { createModelClient, resolveCatalogModels } from './ModelClient'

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

test('resolveCatalogModels prefers providerModels over dbProviderModels and deduplicates customModels', () => {
  const remoteResolved = resolveCatalogModels({
    providerModels: [
      { id: 'remote-b', name: 'Remote B', group: 'default', providerId: 'openai', enabled: false },
      { id: 'shared', name: 'Base Shared', group: 'default', providerId: 'openai', enabled: false }
    ],
    customModels: [
      { id: 'shared', name: 'Custom Shared', group: 'custom', providerId: 'openai', enabled: true }
    ],
    dbProviderModels: [
      { id: 'bundled-a', name: 'Bundled A', group: 'default', providerId: 'openai', enabled: true }
    ],
    modelStatusMap: { 'bundled-a': true }
  })

  expect(remoteResolved.map((m) => [m.id, m.name, m.enabled, Boolean(m.isCustom)])).toEqual([
    ['remote-b', 'Remote B', false, false],
    ['shared', 'Custom Shared', true, true]
  ])

  const dbResolved = resolveCatalogModels({
    providerModels: [],
    customModels: [
      { id: 'custom-c', name: 'Custom C', group: 'custom', providerId: 'openai', enabled: true }
    ],
    dbProviderModels: [
      { id: 'bundled-a', name: 'Bundled A', group: 'default', providerId: 'openai', enabled: true }
    ],
    modelStatusMap: { 'bundled-a': true }
  })

  expect(dbResolved.map((m) => [m.id, m.enabled, Boolean(m.isCustom)])).toEqual([
    ['bundled-a', true, false],
    ['custom-c', true, true]
  ])
})
