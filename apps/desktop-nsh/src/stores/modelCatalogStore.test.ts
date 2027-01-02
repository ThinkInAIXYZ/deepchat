import type { DeepchatBridge } from '@shared/contracts/bridge'
import { afterAll, beforeEach, expect, test } from 'nsh/test'
import { coreStatus, offlinePreviewMode } from '../api/bridge'
import { setDeepchatBridge } from '../api/clients/core'
import {
  availableModels,
  loadModelCatalog,
  providerSummaries,
  selectedModelId,
  selectedProviderId
} from './modelCatalogStore'

type RouteHandler = (input: unknown) => Promise<unknown> | unknown

const routeCalls = new Map<string, unknown[]>()
const routeHandlers = new Map<string, RouteHandler>()

const mockBridge: DeepchatBridge = {
  async invoke(routeName, input) {
    const calls = routeCalls.get(routeName) ?? []
    calls.push(input)
    routeCalls.set(routeName, calls)
    const handler = routeHandlers.get(routeName)
    return (handler ? await handler(input) : {}) as never
  },
  on() {
    return () => {}
  }
}

beforeEach(() => {
  routeCalls.clear()
  routeHandlers.clear()
  setDeepchatBridge(mockBridge)
  coreStatus.set({
    state: 'ready',
    pid: 1,
    socketPath: null,
    userDataPath: null,
    error: null
  })
  offlinePreviewMode.set(false)
  providerSummaries.set([])
  selectedProviderId.set('')
  selectedModelId.set('')

  routeHandlers.set('onboarding.getState', () => ({
    state: { status: 'completed', lastActiveAt: 0, steps: [] }
  }))
  routeHandlers.set('models.getCapabilities', () => ({
    capabilities: {
      supportsReasoning: false,
      supportsSearch: false,
      supportsTemperatureControl: true
    }
  }))
})

afterAll(() => {
  setDeepchatBridge(null)
  coreStatus.set({
    state: 'stopped',
    pid: null,
    socketPath: null,
    userDataPath: null,
    error: null
  })
  providerSummaries.set([])
  selectedProviderId.set('')
  selectedModelId.set('')
})

test('does not resurrect a disappeared bundled model when a remote snapshot has all models disabled', async () => {
  routeHandlers.set('providers.listSummaries', () => ({
    providers: [
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai-completions',
        enable: true
      }
    ]
  }))
  routeHandlers.set('providers.catalog.list', () => ({
    catalogs: [
      {
        providerId: 'openai',
        revision: 2,
        status: 'fresh',
        fetchedAt: 1_700_000_000_000,
        source: 'remote',
        lastErrorCode: null,
        models: [
          {
            id: 'model-b',
            name: 'Model B',
            group: 'default',
            providerId: 'openai',
            enabled: false
          }
        ]
      }
    ]
  }))
  routeHandlers.set('models.getProviderCatalog', () => ({
    catalog: {
      providerModels: [
        {
          id: 'model-b',
          name: 'Model B',
          group: 'default',
          providerId: 'openai',
          enabled: false
        }
      ],
      customModels: [],
      dbProviderModels: [
        {
          id: 'model-a',
          name: 'Model A',
          group: 'default',
          providerId: 'openai',
          enabled: false
        }
      ],
      modelStatusMap: { 'model-a': true }
    }
  }))

  await loadModelCatalog()

  expect(routeCalls.get('models.getProviderCatalog')).toBeUndefined()
  expect(providerSummaries().find((p) => p.id === 'openai')?.models).toEqual([])
  expect(availableModels()).toEqual([])
})

test('missing snapshot fallback applies remote-first and custom model precedence', async () => {
  routeHandlers.set('providers.listSummaries', () => ({
    providers: [
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai-completions',
        enable: true
      },
      {
        id: 'anthropic',
        name: 'Anthropic',
        apiType: 'anthropic',
        enable: true
      }
    ]
  }))
  routeHandlers.set('providers.catalog.list', () => ({
    catalogs: [
      {
        providerId: 'anthropic',
        revision: 1,
        status: 'fresh',
        fetchedAt: 1_700_000_000_000,
        source: 'remote',
        lastErrorCode: null,
        models: [
          {
            id: 'claude-disabled',
            name: 'Claude Disabled',
            group: 'default',
            providerId: 'anthropic',
            enabled: false
          }
        ]
      }
    ]
  }))
  routeHandlers.set('models.getProviderCatalog', (input) => {
    const { providerId } = input as { providerId: string }
    if (providerId === 'openai') {
      return {
        catalog: {
          providerModels: [
            {
              id: 'remote-disabled',
              name: 'Remote Disabled',
              group: 'default',
              providerId: 'openai',
              enabled: false
            },
            {
              id: 'shared-id',
              name: 'Base Shared',
              group: 'default',
              providerId: 'openai',
              enabled: false
            }
          ],
          customModels: [
            {
              id: 'shared-id',
              name: 'Custom Shared',
              group: 'custom',
              providerId: 'openai',
              enabled: true,
              isCustom: true
            },
            {
              id: 'custom-enabled',
              name: 'Custom Enabled',
              group: 'custom',
              providerId: 'openai',
              enabled: true,
              isCustom: true
            }
          ],
          dbProviderModels: [
            {
              id: 'bundled-enabled',
              name: 'Bundled Enabled',
              group: 'default',
              providerId: 'openai',
              enabled: false
            }
          ],
          modelStatusMap: { 'bundled-enabled': true }
        }
      }
    }
    return {
      catalog: {
        providerModels: [],
        customModels: [],
        dbProviderModels: [],
        modelStatusMap: {}
      }
    }
  })

  await loadModelCatalog()

  expect(routeCalls.get('models.getProviderCatalog')).toEqual([{ providerId: 'openai' }])
  expect(providerSummaries().find((p) => p.id === 'anthropic')?.models).toEqual([])
  expect(
    providerSummaries()
      .find((p) => p.id === 'openai')
      ?.models.map((m) => [m.id, m.name])
  ).toEqual([
    ['shared-id', 'Custom Shared'],
    ['custom-enabled', 'Custom Enabled']
  ])
})

test('missing snapshot fallback uses status-merged dbProviderModels when providerModels is empty', async () => {
  routeHandlers.set('providers.listSummaries', () => ({
    providers: [
      {
        id: 'deepseek',
        name: 'DeepSeek',
        apiType: 'openai-completions',
        enable: true
      }
    ]
  }))
  routeHandlers.set('providers.catalog.list', () => {
    throw new Error('catalog list unavailable')
  })
  routeHandlers.set('models.getProviderCatalog', () => ({
    catalog: {
      providerModels: [],
      customModels: [],
      dbProviderModels: [
        {
          id: 'deepseek-chat',
          name: 'DeepSeek Chat',
          group: 'default',
          providerId: 'deepseek',
          enabled: false
        },
        {
          id: 'deepseek-reasoner',
          name: 'DeepSeek Reasoner',
          group: 'default',
          providerId: 'deepseek',
          enabled: false
        }
      ],
      modelStatusMap: { 'deepseek-chat': true }
    }
  }))

  await loadModelCatalog()

  expect(
    providerSummaries()
      .find((p) => p.id === 'deepseek')
      ?.models.map((m) => m.id)
  ).toEqual(['deepseek-chat'])
  expect(availableModels().map((m) => m.id)).toEqual(['deepseek-chat'])
})
