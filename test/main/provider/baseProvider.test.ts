import type { ProviderSettingsPort } from '@/provider/settings'
import type { LLM_PROVIDER, MODEL_META } from '@shared/types/provider'
import { describe, expect, it, vi } from 'vitest'
import { BaseLLMProvider } from '../../../src/main/provider/baseProvider'

class TestProvider extends BaseLLMProvider {
  constructor(
    providerSettings: ProviderSettingsPort,
    private readonly modelFetcher: () => Promise<MODEL_META[]> = async () => []
  ) {
    super(
      {
        id: 'test-provider',
        name: 'Test Provider',
        enable: true,
        apiKey: 'test-key',
        apiHost: '',
        apiVersion: '',
        models: []
      } as unknown as LLM_PROVIDER,
      providerSettings
    )
  }

  public getProviderSnapshot(): LLM_PROVIDER {
    return this.provider
  }

  public createRequestSignal(timeout: number | undefined, signal?: AbortSignal) {
    return this.createModelRequestSignal(timeout ? { timeout } : undefined, signal)
  }

  public onProxyResolved(): void {}

  public async check(): Promise<{ isOk: boolean; errorMsg: string | null }> {
    return { isOk: true, errorMsg: null }
  }

  protected async fetchProviderModels(): Promise<MODEL_META[]> {
    return this.modelFetcher()
  }
}

describe('BaseLLMProvider metadata and request lifecycle', () => {
  const providerSettings = {
    getProviderModels: vi.fn().mockReturnValue([]),
    getCustomModels: vi.fn().mockReturnValue([]),
    getLanguage: vi.fn().mockReturnValue('zh-CN'),
    setProviderModels: vi.fn(),
    getModelStatus: vi.fn().mockReturnValue(false),
    updateCustomModel: vi.fn()
  } as unknown as ProviderSettingsPort

  it('preserves each caller error policy and retries failed model discovery', async () => {
    const error = new Error('model endpoint returned 404')
    const models = [{ id: 'model-1', providerId: 'test-provider' }] as MODEL_META[]
    const fetchModels = vi.fn().mockRejectedValueOnce(error).mockResolvedValue(models)
    const provider = new TestProvider(providerSettings, fetchModels)

    await expect(
      Promise.allSettled([provider.fetchModels(), provider.fetchModels({ suppressErrors: false })])
    ).resolves.toEqual([
      { status: 'fulfilled', value: [] },
      { status: 'rejected', reason: error }
    ])
    expect(fetchModels).toHaveBeenCalledTimes(1)

    await expect(provider.fetchModels()).resolves.toEqual(models)
    expect(fetchModels).toHaveBeenCalledTimes(2)
  })

  it('keeps caller cancellation as the first reason and disposes the model timeout', () => {
    vi.useFakeTimers()
    try {
      const provider = new TestProvider(providerSettings)
      const caller = new AbortController()
      const reason = new DOMException('caller cancelled', 'AbortError')
      const request = provider.createRequestSignal(25, caller.signal)

      caller.abort(reason)

      expect(request.signal?.aborted).toBe(true)
      expect(request.signal?.reason).toBe(reason)
      request.dispose()
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })
})
