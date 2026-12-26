import { beforeEach, describe, expect, it, vi } from 'vitest'

describe('draft store generation settings', () => {
  beforeEach(() => {
    vi.resetModules()
    vi.doMock('pinia', async () => {
      const actual = await vi.importActual<typeof import('pinia')>('pinia')
      return actual
    })
  })

  it('carries draft prompt and generation settings into create input', async () => {
    const { setActivePinia, createPinia } = await import('pinia')
    setActivePinia(createPinia())
    const { useDraftStore } = await import('@/stores/ui/draft')
    const { CreateSessionInputSchema } = await import('@shared/contracts/routes/sessions.routes')
    const draftStore = useDraftStore()
    draftStore.providerId = 'openai'
    draftStore.modelId = 'gpt-4'
    draftStore.updateGenerationSettings({
      systemPrompt: 'Custom prompt',
      temperature: 0.25,
      topP: 0.5,
      timeout: 120_000,
      contextLength: 48_000
    })

    const input = CreateSessionInputSchema.parse(structuredClone(draftStore.toCreateInput('hello')))
    expect(input.generationSettings).toStrictEqual({
      systemPrompt: 'Custom prompt',
      temperature: 0.25,
      topP: 0.5,
      contextLength: 48_000,
      timeout: 120_000
    })
  })

  it('preserves explicit reasoning clears through creation without clearing untouched fields', async () => {
    const { setActivePinia, createPinia } = await import('pinia')
    setActivePinia(createPinia())
    const { useDraftStore } = await import('@/stores/ui/draft')
    const { CreateSessionInputSchema } = await import('@shared/contracts/routes/sessions.routes')
    const draftStore = useDraftStore()
    draftStore.providerId = 'dashscope'
    draftStore.modelId = 'qwen3.8-max'
    expect(draftStore.toCreateInput('hello').generationSettings).toBeUndefined()

    draftStore.updateGenerationSettings({ thinkingBudget: 8192 })
    expect(draftStore.toGenerationSettings()).toStrictEqual({ thinkingBudget: 8192 })
    draftStore.updateGenerationSettings({ thinkingBudget: undefined, reasoningEffort: undefined })
    const input = CreateSessionInputSchema.parse(structuredClone(draftStore.toCreateInput('hello')))
    expect(input.generationSettings).toStrictEqual({
      thinkingBudget: undefined,
      reasoningEffort: undefined
    })

    draftStore.modelId = 'qwen3.8-flash'
    expect(draftStore.toGenerationSettings()).toBeUndefined()
    draftStore.updateGenerationSettings({ reasoningEffort: undefined })
    draftStore.resetGenerationSettings()
    expect(draftStore.toGenerationSettings()).toBeUndefined()
  })
})
