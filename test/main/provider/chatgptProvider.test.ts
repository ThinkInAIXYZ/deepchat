import { afterEach, expect, it, vi } from 'vitest'
import {
  buildResolvedCapabilitySnapshot,
  resolveCapabilityIdentity
} from '@/provider/capabilityIdentity'
import { DEFAULT_PROVIDERS } from '@/provider/defaults'
import { AiSdkProvider } from '@/provider/providers/aiSdkProvider'
import type { ProviderSettingsPort } from '@/provider/settings'

vi.mock('@/provider/auth/chatgpt', () => ({
  getGlobalChatGPTAuth: () => ({ getAccessToken: async () => 'test-token' })
}))

vi.mock('@/provider/providerDbLoader', async () => {
  const { readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')
  const { openai } = JSON.parse(readFileSync('resources/model-db/providers.json', 'utf8')).providers
  return {
    providerDbLoader: {
      getDb: () => ({ providers: { openai } }),
      subscribeCatalogChanges: vi.fn()
    }
  }
})

afterEach(() => {
  vi.unstubAllGlobals()
})

it('uses visible ChatGPT models and their account-specific reasoning levels in server order', async () => {
  const fetchModels = vi.fn().mockResolvedValue(
    Response.json({
      models: [
        { slug: 'hidden', visibility: 'hide' },
        { slug: 'gpt-image-1', visibility: 'list' },
        {
          slug: 'gpt-6.3-astra',
          display_name: 'GPT-6.3 Astra',
          description: ' Complex work ',
          visibility: 'list',
          context_window: 272000,
          input_modalities: ['text', 'image'],
          supported_reasoning_levels: [
            { effort: 'low' },
            { effort: 'high' },
            null,
            { effort: 'high' },
            'max',
            'unknown'
          ]
        },
        { slug: 'gpt-6.3-astra', visibility: 'list' },
        { slug: 'gpt-6.2-sol', visibility: 'list', supported_reasoning_levels: [] },
        {
          slug: 'gpt-6.1-terra',
          visibility: 'list',
          supported_reasoning_levels: [{ effort: 'unknown' }]
        }
      ]
    })
  )
  vi.stubGlobal('fetch', fetchModels)
  const config = DEFAULT_PROVIDERS.find(({ id }) => id === 'chatgpt')!
  const settings = {
    getProviderModels: () => [],
    getCustomModels: () => []
  } as unknown as ProviderSettingsPort
  const provider = new AiSdkProvider(config, settings, { getLanguage: () => 'en-US' })
  const models = await provider.fetchCatalog()
  expect(fetchModels).toHaveBeenCalledWith(
    'https://api.openai.com/v1/models',
    expect.objectContaining({
      headers: expect.objectContaining({ Authorization: 'Bearer test-token' })
    })
  )
  expect(models.map((model) => model.id)).toEqual(['gpt-6.3-astra', 'gpt-6.2-sol', 'gpt-6.1-terra'])
  expect(models[0]).toMatchObject({
    name: 'GPT-6.3 Astra',
    description: 'Complex work',
    contextLength: 272000,
    vision: true,
    reasoning: true,
    reasoningEffortOptions: ['low', 'high', 'max']
  })
  expect(models[1]).toMatchObject({ reasoning: false, reasoningEffortOptions: [] })
  expect(models[2]).not.toHaveProperty('reasoningEffortOptions')
  const snapshots = models.map((model) =>
    buildResolvedCapabilitySnapshot(
      resolveCapabilityIdentity({ providerId: model.providerId, modelId: model.id }),
      { reasoningEffortOptions: model.reasoningEffortOptions }
    )
  )
  expect(snapshots[0].identity).toMatchObject({
    providerId: 'openai',
    catalogModelId: 'gpt-6.3-astra'
  })
  expect(snapshots[0].reasoningPortrait?.effortOptions).toEqual(['low', 'high', 'max'])
  expect(snapshots[1]).toMatchObject({ supportsReasoning: false, supportsReasoningEffort: false })
  expect(snapshots[2].reasoningPortrait?.effortOptions).toContain('medium')
})
