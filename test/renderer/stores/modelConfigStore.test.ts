import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import type { ModelConfig } from '@shared/types/provider'
import { ModelType } from '@shared/model'

vi.unmock('pinia')

const mocks = vi.hoisted(() => ({
  getModelConfig: vi.fn(),
  setModelConfig: vi.fn(),
  resetModelConfig: vi.fn(),
  onModelConfigChanged: vi.fn()
}))

vi.mock('../../../src/renderer/api/ModelClient', () => ({
  createModelClient: () => ({
    getModelConfig: mocks.getModelConfig,
    setModelConfig: mocks.setModelConfig,
    resetModelConfig: mocks.resetModelConfig,
    onModelConfigChanged: mocks.onModelConfigChanged
  })
}))

import { useModelConfigStore } from '../../../src/renderer/src/stores/modelConfigStore'

const createConfig = (maxTokens: number): ModelConfig => ({
  maxTokens,
  contextLength: 128_000,
  vision: false,
  functionCall: true,
  reasoning: false,
  type: ModelType.Chat
})

describe('modelConfigStore', () => {
  let changeListener: ((payload: Record<string, unknown>) => void) | undefined

  beforeEach(() => {
    vi.clearAllMocks()
    changeListener = undefined
    mocks.onModelConfigChanged.mockImplementation((listener) => {
      changeListener = listener
    })
    setActivePinia(createPinia())
  })

  it('caches the config returned by the server after saving', async () => {
    const submitted = createConfig(32_000)
    const saved = { ...createConfig(65_000), isUserDefined: true }
    mocks.setModelConfig.mockResolvedValue(saved)
    const store = useModelConfigStore()

    await store.setModelConfig('gpt-4.1', 'openai', submitted)

    expect(mocks.getModelConfig).not.toHaveBeenCalled()
    expect(await store.getModelConfig('gpt-4.1', 'openai')).toEqual(saved)
    expect(mocks.getModelConfig).not.toHaveBeenCalled()
  })

  it('invalidates a cached config when a config change event arrives', async () => {
    const first = createConfig(32_000)
    const second = { ...createConfig(65_000), isUserDefined: true }
    mocks.getModelConfig.mockResolvedValueOnce(first).mockResolvedValueOnce(second)
    const store = useModelConfigStore()

    expect(await store.getModelConfig('gpt-4.1', 'openai')).toEqual(first)
    expect(await store.getModelConfig('gpt-4.1', 'openai')).toEqual(first)
    expect(mocks.getModelConfig).toHaveBeenCalledTimes(1)

    changeListener?.({
      changeType: 'updated',
      providerId: 'openai',
      modelId: 'gpt-4.1',
      version: 1
    })

    expect(await store.getModelConfig('gpt-4.1', 'openai')).toEqual(second)
    expect(mocks.getModelConfig).toHaveBeenCalledTimes(2)
  })
})
