import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { ModelConfigHelper } from '../../../src/main/provider/modelConfig'
import { ModelType } from '../../../src/shared/model'
import type { ModelConfig } from '@shared/types/provider'
import { providerDbLoader } from '../../../src/main/provider/providerDbLoader'
import { modelCapabilities } from '../../../src/main/provider/modelCapabilities'

// Mock electron-store with in-memory storage
const mockStores = new Map<string, Record<string, any>>()

const rebuildModelCapabilities = () => {
  const capabilities = modelCapabilities as unknown as { rebuildIndexFromDb: () => void }
  capabilities.rebuildIndexFromDb()
}

vi.mock('electron-store', () => {
  return {
    default: class MockElectronStore {
      private storePath: string
      private data: Record<string, any>

      constructor(options: { name: string }) {
        this.storePath = options.name
        if (!mockStores.has(this.storePath)) {
          mockStores.set(this.storePath, {})
        }
        this.data = mockStores.get(this.storePath)!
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
        Object.keys(this.data).forEach((key) => delete this.data[key])
      }

      get store() {
        return { ...this.data }
      }

      get path() {
        return `/mock/path/${this.storePath}.json`
      }
    }
  }
})

describe('ModelConfigHelper', () => {
  let modelConfigHelper: ModelConfigHelper
  let originalStoreData: Map<string, Record<string, any>>

  beforeEach(() => {
    // Save original store state for restoration
    originalStoreData = new Map()
    mockStores.forEach((value, key) => {
      originalStoreData.set(key, { ...value })
    })

    // Clear stores for clean test state
    mockStores.clear()

    // Initialize test instances
    modelConfigHelper = new ModelConfigHelper()
  })

  afterEach(() => {
    // Restore original store state
    mockStores.clear()
    originalStoreData.forEach((value, key) => {
      mockStores.set(key, value)
    })

    vi.restoreAllMocks()
    rebuildModelCapabilities()
  })

  describe('Core CRUD Operations', () => {
    const testProviderId = 'test-openai'
    const testConfig: ModelConfig = {
      maxTokens: 8000,
      contextLength: 16000,
      temperature: 0.8,
      vision: true,
      functionCall: true,
      reasoning: false,
      type: ModelType.Chat
    }

    it.each([
      {
        label: 'Anthropic',
        modelId: 'claude-future-model',
        providerId: 'anthropic',
        providerApiType: 'anthropic',
        contextLength: 200_000,
        maxTokens: 32_000
      },
      {
        label: 'AWS Bedrock',
        modelId: 'anthropic.claude-future-model-v1:0',
        providerId: 'aws-bedrock',
        providerApiType: 'aws-bedrock',
        contextLength: 200_000,
        maxTokens: 32_000
      },
      {
        label: 'ACP',
        modelId: 'local-agent',
        providerId: 'acp',
        providerApiType: 'acp',
        contextLength: 8192,
        maxTokens: 4096
      }
    ])(
      'preserves the $label fallback for models that are not in the catalog',
      ({ modelId, providerId, providerApiType, contextLength, maxTokens }) => {
        expect(
          modelConfigHelper.getModelConfig(
            modelId,
            providerId,
            undefined,
            undefined,
            undefined,
            providerApiType
          )
        ).toMatchObject({
          contextLength,
          maxTokens,
          isUserDefined: false
        })
      }
    )

    it('should handle multiple configurations and bulk operations', () => {
      const config1 = { ...testConfig, maxTokens: 5000 }
      const config2 = { ...testConfig, maxTokens: 10000 }

      // Set multiple configurations
      modelConfigHelper.setModelConfig('model1', testProviderId, config1)
      modelConfigHelper.setModelConfig('model2', testProviderId, config2)

      // Verify count and provider-specific retrieval
      const allConfigs = modelConfigHelper.getAllModelConfigs()
      expect(Object.keys(allConfigs)).toHaveLength(2)

      const providerConfigs = modelConfigHelper.getProviderModelConfigs(testProviderId)
      expect(providerConfigs).toHaveLength(2)
      expect(providerConfigs.map((c) => c.modelId)).toContain('model1')
      expect(providerConfigs.map((c) => c.modelId)).toContain('model2')

      // Test export/import
      const exportedConfigs = modelConfigHelper.exportConfigs()
      modelConfigHelper.clearAllConfigs()
      expect(Object.keys(modelConfigHelper.getAllModelConfigs())).toHaveLength(0)

      modelConfigHelper.importConfigs(exportedConfigs, false)
      expect(Object.keys(modelConfigHelper.getAllModelConfigs())).toHaveLength(2)
      expect(modelConfigHelper.getModelConfig('model1', testProviderId).maxTokens).toBe(5000)
    })
  })

  describe('Configuration Priority', () => {
    it('should maintain configuration isolation between different providers', () => {
      const modelId = 'test-isolation-model'
      const provider1 = 'provider-1'
      const provider2 = 'provider-2'

      // Set different configurations for same model with different providers
      const config1: ModelConfig = {
        maxTokens: 1111,
        contextLength: 2222,
        temperature: 0.1,
        vision: true,
        functionCall: true,
        reasoning: false,
        type: ModelType.Chat
      }

      const config2: ModelConfig = {
        maxTokens: 3333,
        contextLength: 4444,
        temperature: 0.9,
        vision: false,
        functionCall: false,
        reasoning: true,
        type: ModelType.Chat
      }

      modelConfigHelper.setModelConfig(modelId, provider1, config1)
      modelConfigHelper.setModelConfig(modelId, provider2, config2)

      // Verify configurations are isolated
      const retrievedConfig1 = modelConfigHelper.getModelConfig(modelId, provider1)
      const retrievedConfig2 = modelConfigHelper.getModelConfig(modelId, provider2)

      expect(retrievedConfig1).toMatchObject(config1)
      expect(retrievedConfig1.isUserDefined).toBe(true)
      expect(retrievedConfig2).toMatchObject(config2)
      expect(retrievedConfig2.isUserDefined).toBe(true)
      expect(retrievedConfig1.maxTokens).toBe(1111)
      expect(retrievedConfig2.maxTokens).toBe(3333)

      // Reset one should not affect the other
      modelConfigHelper.resetModelConfig(modelId, provider1)

      const configAfterReset1 = modelConfigHelper.getModelConfig(modelId, provider1)
      const configAfterReset2 = modelConfigHelper.getModelConfig(modelId, provider2)

      expect(configAfterReset1.maxTokens).not.toBe(1111) // Should be reset
      expect(configAfterReset2).toMatchObject(config2) // Should remain unchanged
      expect(configAfterReset2.isUserDefined).toBe(true)
    })
  })

  describe('User-only persistence', () => {
    const providerId = 'openai'
    const providerManagedModelId = 'gpt-5-mini'

    it('rejects provider-derived entries during import', () => {
      const helperAny = modelConfigHelper as any
      const providerKey = helperAny.generateCacheKey(providerId, providerManagedModelId)
      modelConfigHelper.importConfigs({
        [providerKey]: {
          id: providerManagedModelId,
          providerId,
          source: 'provider',
          config: {
            maxTokens: 64000,
            contextLength: 128000,
            vision: false,
            functionCall: true,
            reasoning: false,
            type: ModelType.Chat,
            isUserDefined: false
          }
        }
      })

      expect(modelConfigHelper.hasUserConfig(providerManagedModelId, providerId)).toBe(false)
      expect(modelConfigHelper.exportConfigs()).not.toHaveProperty(providerKey)
    })
  })

  describe('Edge Cases and Error Handling', () => {
    it.each([
      { label: 'empty model IDs', modelId: '', providerId: 'test-provider' },
      { label: 'missing provider IDs', modelId: 'test-model', providerId: undefined }
    ])('returns safe defaults for $label', ({ modelId, providerId }) => {
      expect(modelConfigHelper.getModelConfig(modelId, providerId)).toMatchObject({
        maxTokens: 4096,
        contextLength: 16000,
        temperature: 0.6,
        vision: false,
        functionCall: true,
        reasoning: false,
        type: ModelType.Chat,
        isUserDefined: false
      })
    })
  })

  describe('Interleaved Thinking Defaults', () => {
    it('drops the legacy interleaved thinking key from configs already persisted on disk', () => {
      const helperAny = modelConfigHelper as any
      const cacheKey = helperAny.generateCacheKey('zenmux', 'moonshotai/kimi-k2.5')
      const store = helperAny.modelConfigStore
      store.set(cacheKey, {
        id: 'moonshotai/kimi-k2.5',
        providerId: 'zenmux',
        source: 'user',
        config: {
          maxTokens: 8192,
          contextLength: 128000,
          temperature: 0.7,
          vision: false,
          functionCall: true,
          reasoning: true,
          type: ModelType.Chat,
          forceInterleavedThinkingCompat: true
        }
      })

      const refreshedHelper = new ModelConfigHelper()
      const config = refreshedHelper.getModelConfig('moonshotai/kimi-k2.5', 'zenmux')

      expect(config).not.toHaveProperty('forceInterleavedThinkingCompat')
      expect(config.maxTokens).toBe(8192)
      expect(config.isUserDefined).toBe(true)

      const stored = refreshedHelper.getProviderModelConfigs('zenmux')
      expect(stored).toHaveLength(1)
      expect(stored[0].config).not.toHaveProperty('forceInterleavedThinkingCompat')
    })

    it('keeps exclusive reasoning defaults implicit and preserves budget intent', () => {
      vi.spyOn(providerDbLoader, 'getDb').mockReturnValue({
        providers: {
          demo: {
            id: 'demo',
            models: [
              {
                id: 'qwen3.8-max',
                extra_capabilities: {
                  reasoning: {
                    supported: true,
                    mode: 'effort',
                    effort: 'xhigh',
                    effort_options: ['none', 'low', 'medium', 'xhigh'],
                    budget_exclusive_with_effort: true,
                    budget: { min: 0, max: 262144, default: 131072 }
                  }
                }
              }
            ]
          }
        }
      })
      rebuildModelCapabilities()
      const defaults = modelConfigHelper.getModelConfig('qwen3.8-max', 'demo')
      expect(defaults.reasoningEffort).toBeUndefined()
      expect(defaults.thinkingBudget).toBeUndefined()
      modelConfigHelper.setModelConfig('qwen3.8-max', 'demo', { thinkingBudget: 8192 })
      const budget = modelConfigHelper.getModelConfig('qwen3.8-max', 'demo')
      expect(budget.thinkingBudget).toBe(8192)
      expect(budget.reasoningEffort).toBeUndefined()
    })
  })

  describe('Text-only input providers', () => {
    it('keeps AI Stupid Level routing modes and catalog-matched pinned ids text-only', () => {
      const getDbSpy = vi.spyOn(providerDbLoader, 'getDb').mockReturnValue({
        providers: {
          anthropic: {
            id: 'anthropic',
            models: [
              {
                id: 'claude-sonnet-4-6',
                tool_call: true,
                modalities: { input: ['text', 'image', 'pdf'], output: ['text'] },
                limit: { context: 200000, output: 64000 }
              }
            ]
          }
        }
      } as any)
      rebuildModelCapabilities()

      // The vendor catalog grants image input to the pinned id.
      expect(modelConfigHelper.getModelConfig('claude-sonnet-4-6', 'anthropic').vision).toBe(true)

      // Through the text-only router the id keeps its catalog limits but takes text only.
      const pinned = modelConfigHelper.getModelConfig('claude-sonnet-4-6', 'aistupidlevel')
      expect(pinned).toMatchObject({ vision: false, contextLength: 200000 })
      expect(modelConfigHelper.getModelConfig('auto-tooling', 'aistupidlevel').vision).toBe(false)

      // Saving the model from Model Config cannot persist image input either.
      expect(
        modelConfigHelper.setModelConfig('claude-sonnet-4-6', 'aistupidlevel', {
          ...pinned,
          vision: true
        }).vision
      ).toBe(false)
      expect(modelConfigHelper.getModelConfig('claude-sonnet-4-6', 'aistupidlevel').vision).toBe(
        false
      )

      getDbSpy.mockRestore()
    })
  })
})
