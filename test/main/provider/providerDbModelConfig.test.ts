import { describe, it, expect, beforeEach, vi } from 'vitest'

const state = vi.hoisted(() => ({
  mockStores: new Map<string, Record<string, any>>(),
  mockDb: null as any
}))
vi.mock('electron-store', () => {
  return {
    default: class MockElectronStore {
      private storePath: string
      private data: Record<string, any>
      constructor(options: { name: string }) {
        this.storePath = options.name
        if (!state.mockStores.has(this.storePath)) state.mockStores.set(this.storePath, {})
        this.data = state.mockStores.get(this.storePath)!
      }
      get(key: string) {
        return this.data[key]
      }
      set(key: string, value: any) {
        this.data[key] = value
      }
      delete(key: string) {
        delete this.data[key]
      }
      has(key: string) {
        return key in this.data
      }
      clear() {
        Object.keys(this.data).forEach((k) => delete this.data[k])
      }
      get store() {
        return { ...this.data }
      }
      get path() {
        return `/mock/${this.storePath}.json`
      }
    }
  }
})

vi.mock('../../../src/main/provider/providerDbLoader', () => {
  return {
    providerDbLoader: {
      getDb: () => state.mockDb,
      initialize: async () => {},
      subscribeCatalogChanges: vi.fn()
    }
  }
})

import { ModelConfigHelper } from '../../../src/main/provider/modelConfig'
import { modelCapabilities } from '../../../src/main/provider/modelCapabilities'
import { resolveCapabilityIdentity } from '../../../src/main/provider/capabilityIdentity'
import { ModelType } from '@shared/model'

describe('Provider DB strict matching and user overrides', () => {
  beforeEach(() => {
    state.mockStores.clear()
    state.mockDb = {
      providers: {
        openai: {
          id: 'openai',
          name: 'OpenAI',
          models: [
            {
              id: 'gpt-5.6-sol',
              limit: { context: 1_050_000, output: 128_000 },
              modalities: { input: ['text', 'image'], output: ['text'] },
              tool_call: true
            },
            {
              id: 'gpt-image-2',
              type: 'imageGeneration',
              limit: { context: 8192, output: 8192 },
              modalities: { input: ['text', 'image'], output: ['image'] },
              tool_call: false
            },
            {
              id: 'opaque-renderer',
              type: 'imageGeneration',
              limit: { context: 65_536, output: 8_192 },
              modalities: { input: ['text'], output: ['image'] },
              tool_call: false
            }
          ]
        },
        'test-provider': {
          id: 'test-provider',
          name: 'Test Provider',
          models: [
            {
              id: 'test-model',
              limit: { context: 10000, output: 2000 },
              modalities: { input: ['text', 'image'] },
              tool_call: true,
              reasoning: {
                supported: true,
                budget: { default: 12345 },
                effort: 'low',
                verbosity: 'high'
              },
              search: { supported: true, forced_search: false, search_strategy: 'turbo' }
            },
            {
              id: 'partial-limit',
              limit: { context: 16000 },
              modalities: { input: ['text'] }
            },
            {
              id: 'large-output',
              limit: { context: 200000, output: 64000 },
              modalities: { input: ['text'] }
            },
            {
              id: 'no-limit'
            },
            {
              id: 'tool-call-disabled',
              tool_call: false
            },
            {
              id: 'claude-portrait',
              reasoning: {
                supported: true,
                default: true
              },
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  default_enabled: false,
                  mode: 'budget',
                  budget: { min: 1024, default: 2048 }
                }
              }
            },
            {
              id: 'gemini-budget',
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  default_enabled: true,
                  mode: 'budget',
                  budget: { min: 0, max: 24576, default: -1, auto: -1, off: 0, unit: 'tokens' }
                }
              }
            },
            {
              id: 'gpt-5.2',
              reasoning: {
                supported: true,
                default: true
              },
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  default_enabled: false,
                  mode: 'effort',
                  effort: 'none',
                  effort_options: ['none', 'low', 'medium', 'high', 'xhigh'],
                  verbosity: 'medium',
                  verbosity_options: ['low', 'medium', 'high']
                }
              }
            }
          ]
        },
        aihubmix: {
          id: 'aihubmix',
          name: 'AIHubMix',
          models: [
            {
              id: 'kimi-k3',
              limit: { context: 8192, output: 1024 },
              reasoning: { supported: true, default: true }
            }
          ]
        },
        moonshot: {
          id: 'moonshot',
          name: 'Moonshot',
          models: [
            {
              id: 'kimi-k3',
              limit: { context: 1048576, output: 131072 },
              modalities: { input: ['text', 'image', 'video'], output: ['text'] },
              tool_call: true,
              temperature: false,
              reasoning: { supported: true, default: true },
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  interleaved: true,
                  summaries: true,
                  visibility: 'summary',
                  continuation: ['thinking_blocks']
                }
              }
            },
            {
              id: 'moonshotai/kimi-k2.6',
              reasoning: {
                supported: true,
                default: true
              },
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  default_enabled: true,
                  mode: 'budget',
                  budget: { min: 0, max: 32768, default: 8192 }
                }
              }
            },
            {
              id: 'moonshotai/kimi-k2.6:thinking',
              reasoning: {
                supported: true,
                default: false
              },
              extra_capabilities: {
                reasoning: {
                  supported: true,
                  default_enabled: false,
                  mode: 'budget',
                  budget: { min: 0, max: 32768, default: 8192 }
                }
              }
            }
          ]
        },
        alpha: {
          id: 'alpha',
          models: [
            { id: 'shared-model', limit: { context: 11111, output: 1111 } },
            { id: 'foreign-only', limit: { context: 55555, output: 5555 } }
          ]
        },
        beta: {
          id: 'beta',
          models: [{ id: 'shared-model', limit: { context: 22222, output: 2222 } }]
        },
        minimax: {
          id: 'minimax',
          name: 'MiniMax',
          models: [
            {
              id: 'MiniMax-M2.5',
              limit: { context: 204800, output: 131072 },
              modalities: { input: ['text'], output: ['text'] },
              tool_call: true,
              reasoning: {
                supported: true,
                default: true
              },
              extra_capabilities: {
                reasoning: {
                  supported: true
                }
              }
            },
            {
              id: 'MiniMax-M3',
              limit: { context: 512000, output: 128000 },
              modalities: { input: ['text', 'image', 'video'], output: ['text'] },
              tool_call: true,
              reasoning: {
                supported: true,
                default: true
              },
              extra_capabilities: {
                reasoning: {
                  supported: true
                }
              }
            }
          ]
        }
      }
    }
    ;(modelCapabilities as any).rebuildIndexFromDb()
  })

  it('matches Magpie source-prefixed models without changing their request IDs', () => {
    state.mockDb.providers.aihubmix.models.push({
      id: 'gpt-5.6-sol',
      modalities: { input: ['text'] },
      reasoning: { supported: false }
    })
    ;(modelCapabilities as any).rebuildIndexFromDb()
    const helper = new ModelConfigHelper()

    for (const prefix of ['codex', 'cursor', 'custom-source']) {
      const modelId = `${prefix}/gpt-5.6-sol`
      const identity = resolveCapabilityIdentity({ providerId: 'magpie', modelId })
      expect(identity).toEqual({
        providerId: 'openai',
        requestModelId: modelId,
        catalogMatched: true,
        catalogModelId: 'gpt-5.6-sol'
      })
      expect(helper.getModelConfig(modelId, 'magpie')).toMatchObject({
        contextLength: 1_050_000,
        vision: true,
        reasoning: true,
        functionCall: true
      })
    }

    expect(helper.getModelConfig('cursor/kimi-k3', 'magpie')).toMatchObject({
      contextLength: 1_048_576,
      vision: true,
      reasoning: true
    })
    expect(helper.getModelConfig('codex/gpt-5.6-sol', 'magpie', 'aihubmix')).toMatchObject({
      vision: false,
      reasoning: false
    })
    expect(
      resolveCapabilityIdentity({ providerId: 'custom-relay', modelId: 'codex/gpt-5.6-sol' })
    ).toMatchObject({
      providerId: 'openai',
      requestModelId: 'codex/gpt-5.6-sol',
      catalogMatched: true,
      catalogModelId: 'gpt-5.6-sol'
    })
    expect(
      resolveCapabilityIdentity({ providerId: 'magpie', modelId: 'cursor/auto' })
    ).toMatchObject({ requestModelId: 'cursor/auto', catalogMatched: false })
  })

  it('applies partial fallbacks when limit fields are missing', () => {
    const helper = new ModelConfigHelper()
    const cfg1 = helper.getModelConfig('partial-limit', 'test-provider')
    expect(cfg1.contextLength).toBe(16000)
    expect(cfg1.maxTokens).toBe(8000)
    expect(cfg1.derivedMaxTokens).toBe(true)
    expect(cfg1.enableSearch).toBe(false)
    expect(cfg1.forcedSearch).toBe(false)
    expect(cfg1.searchStrategy).toBe('turbo')

    const cfg2 = helper.getModelConfig('no-limit', 'test-provider')
    expect(cfg2.contextLength).toBe(1_000_000)
    expect(cfg2.maxTokens).toBe(32_000)
    expect(cfg2.derivedMaxTokens).toBe(true)
    expect(cfg2.functionCall).toBe(true)
    expect(cfg2.enableSearch).toBe(false)
    expect(cfg2.forcedSearch).toBe(false)
    expect(cfg2.searchStrategy).toBe('turbo')
  })

  it('marks derived outputs separately from catalog and user limits', () => {
    const helper = new ModelConfigHelper()
    const baseConfig = {
      vision: false,
      functionCall: true,
      reasoning: false,
      type: ModelType.Chat,
      isUserDefined: true
    }

    expect(helper.getModelConfig('no-limit', 'test-provider').derivedMaxTokens).toBe(true)
    expect(helper.getModelConfig('test-model', 'test-provider').derivedMaxTokens).toBeUndefined()

    helper.setModelConfig('no-limit', 'test-provider', {
      ...baseConfig,
      contextLength: 1_000_000,
      maxTokens: 65_000
    })
    const explicitUser = helper.getModelConfig('no-limit', 'test-provider')
    expect(explicitUser).toMatchObject({ contextLength: 1_000_000, maxTokens: 65_000 })
    expect(explicitUser.derivedMaxTokens).toBeUndefined()

    helper.setModelConfig('no-limit', 'test-provider', {
      ...baseConfig,
      contextLength: 16_000,
      maxTokens: 9999,
      derivedMaxTokens: true
    })
    const derivedUser = helper.getModelConfig('no-limit', 'test-provider')
    expect(derivedUser).toMatchObject({ contextLength: 16_000, maxTokens: 8000 })
    expect(derivedUser.derivedMaxTokens).toBe(true)
  })

  it('ignores derived custom facts when the user config is derived', () => {
    const helper = new ModelConfigHelper()
    helper.setModelConfig('custom-derived', 'test-provider', {
      contextLength: 48_000,
      maxTokens: 24_000,
      derivedMaxTokens: true,
      vision: false,
      functionCall: true,
      reasoning: false,
      type: ModelType.Chat,
      isUserDefined: true
    })

    const config = helper.getModelConfig('custom-derived', 'test-provider', undefined, undefined, {
      id: 'custom-derived',
      name: 'Custom derived',
      providerId: 'test-provider',
      group: 'custom',
      isCustom: true,
      contextLength: 8192,
      maxTokens: 4096
    })

    expect(config).toMatchObject({ contextLength: 48_000, maxTokens: 24_000 })
    expect(config.derivedMaxTokens).toBe(true)
  })

  it('derives a custom model output after its user config is removed', () => {
    const helper = new ModelConfigHelper()

    const config = helper.getModelConfig('custom-reset', 'test-provider', undefined, undefined, {
      id: 'custom-reset',
      name: 'Custom reset',
      providerId: 'test-provider',
      group: 'custom',
      isCustom: true,
      contextLength: 8192
    })

    expect(config).toMatchObject({ contextLength: 8192, maxTokens: 4096 })
    expect(config.derivedMaxTokens).toBe(true)
  })

  it.each([
    { contextLength: 8192, maxTokens: 32_000 },
    { contextLength: 2048, maxTokens: 8192 }
  ])(
    're-reads source-conflict limits $contextLength/$maxTokens without rewriting them',
    ({ contextLength, maxTokens }) => {
      const helper = new ModelConfigHelper()
      helper.setModelConfig('source-conflict', 'openrouter', {
        contextLength,
        maxTokens,
        vision: false,
        functionCall: true,
        reasoning: false,
        type: ModelType.Chat,
        isUserDefined: true
      })

      const config = helper.getModelConfig('source-conflict', 'openrouter')

      expect(config).toMatchObject({ contextLength, maxTokens })
      expect(config.derivedMaxTokens).toBeUndefined()
    }
  )

  it('uses the effective context only for missing output limits', () => {
    const helper = new ModelConfigHelper()
    const resolve = (id: string, contextLength: number) =>
      helper.getModelConfig(id, 'test-provider', undefined, undefined, {
        id,
        name: id,
        providerId: 'test-provider',
        group: 'default',
        contextLength
      })

    expect(resolve('partial-limit', 1_000_000).maxTokens).toBe(32_000)
    expect(resolve('no-limit', 8193).maxTokens).toBe(4096)
    expect(resolve('test-model', 1_000_000).maxTokens).toBe(2000)
  })

  it('derives an unmatched Anthropic fallback output from the supplied context', () => {
    const helper = new ModelConfigHelper()
    const anthropicFallback = helper.getModelConfig(
      'claude-unmatched-window',
      'anthropic',
      undefined,
      undefined,
      {
        id: 'claude-unmatched-window',
        name: 'Claude unmatched window',
        providerId: 'anthropic',
        group: 'default',
        contextLength: 16384
      }
    )

    expect(anthropicFallback).toMatchObject({
      contextLength: 16384,
      maxTokens: 8192
    })
    expect(helper.getModelConfig('claude-unmatched-window', 'anthropic')).toMatchObject({
      contextLength: 200_000,
      maxTokens: 32_000
    })
  })

  it('keeps resolved custom model facts above the generic fallback', () => {
    const helper = new ModelConfigHelper()

    expect(
      helper.getModelConfig('gpt-4o-mini', 'new-api', undefined, undefined, {
        id: 'gpt-4o-mini',
        name: 'GPT-4o mini',
        providerId: 'new-api',
        group: 'custom',
        contextLength: 128_000,
        maxTokens: 16_384
      })
    ).toMatchObject({
      contextLength: 128_000,
      maxTokens: 16_384
    })
  })

  it('uses the dominant catalog profile when limits differ but capabilities agree', () => {
    const helper = new ModelConfigHelper()

    const cfg = helper.getModelConfig('shared-model', 'new-api')

    expect(cfg.contextLength).toBe(22222)
    expect(cfg.maxTokens).toBe(2222)
  })

  it('matches DB with case-insensitive provider/model IDs for provider data (strictly lowercase in DB)', () => {
    const helper = new ModelConfigHelper()
    const cfg = helper.getModelConfig('TEST-MODEL', 'TEST-PROVIDER')
    expect(cfg.contextLength).toBe(10000)
    expect(cfg.maxTokens).toBe(2000)
  })

  it('matches mixed-case provider DB model IDs case-insensitively', () => {
    const helper = new ModelConfigHelper()

    const cfg = helper.getModelConfig('minimax-m2.5', 'minimax')

    expect(cfg.contextLength).toBe(204800)
    expect(cfg.maxTokens).toBe(32000)
    expect(cfg.functionCall).toBe(true)
    expect(cfg.reasoning).toBe(true)
  })
})
