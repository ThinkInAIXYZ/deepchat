import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiEndpointType, ModelType } from '../../../src/shared/model'

describe('ProviderSettings provider model capability mapping', () => {
  const loadProviderSettings = async () => {
    const { ProviderSettings } = await import('../../../src/main/provider/settings')
    const { modelCapabilities } = await import('../../../src/main/provider/modelCapabilities')
    return { ProviderSettings, modelCapabilities }
  }

  beforeEach(() => {
    vi.resetModules()
    vi.restoreAllMocks()
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it.each([
    ['openai', 'openai', 'gpt-4o-image', undefined, true, false],
    ['anthropic-proxy', 'openai-compatible', 'gpt-image-1', undefined, true, false],
    ['custom', 'gemini', 'gpt-image-1', undefined, false, false],
    ['vertex', 'vertex', 'gpt-image-1', undefined, false, false],
    ['grok', 'grok', 'grok-2-image', 'image-generation', false, false],
    ['grok', 'grok', 'sora-2', 'video-generation', false, true],
    ['new-api', 'new-api', 'gpt-image-1', 'gemini', false, false],
    ['new-api', 'new-api', 'custom-image', 'image-generation', true, false],
    ['new-api', 'new-api', 'custom-video', 'video-generation', false, true],
    ['apimart', 'apimart', 'custom-image', 'image-generation', true, false],
    ['unknown', 'unknown', 'gpt-image-1', undefined, false, false]
  ])(
    'projects media settings for %s/%s/%s via %s',
    async (providerId, apiType, modelId, endpointType, image, video) => {
      const { ProviderSettings } = await loadProviderSettings()
      const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
        providerHelper: { getProviderById: () => ({ id: providerId, apiType }) },
        providerModelHelper: { getProviderModelRouteMetadata: () => ({ endpointType }) },
        getModelRouteConfig: () => ({})
      }) as InstanceType<typeof ProviderSettings>

      expect(presenter.getCapabilitySnapshot({ providerId, modelId }).mediaSettings).toEqual({
        image,
        video
      })
    }
  )

  it.each([
    ['production-art', ApiEndpointType.Image, true],
    ['gpt-image-1', ApiEndpointType.Chat, false],
    ['sora-2', ApiEndpointType.Video, false]
  ])('projects Azure deployment %s via %s', async (modelId, apiEndpoint, image) => {
    const { ProviderSettings } = await loadProviderSettings()
    const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
      providerHelper: {
        getProviderById: () => ({ id: 'azure-openai', apiType: 'openai-completions' })
      },
      providerModelHelper: { getProviderModelRouteMetadata: () => undefined },
      getModelRouteConfig: () => ({ apiEndpoint })
    }) as InstanceType<typeof ProviderSettings>

    expect(
      presenter.getCapabilitySnapshot({ providerId: 'azure-openai', modelId }).mediaSettings
    ).toEqual({ image, video: false })
  })

  it('uses draft media routes without rewriting stored routes or explicit capability ownership', async () => {
    const { ProviderSettings } = await loadProviderSettings()
    const storedRoute = { endpointType: 'gemini', type: ModelType.ImageGeneration }
    const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
      providerHelper: {
        getProviderById: () => ({
          id: 'new-api',
          apiType: 'new-api',
          capabilityProviderId: 'google'
        })
      },
      providerModelHelper: { getProviderModelRouteMetadata: () => storedRoute },
      getModelRouteConfig: () => ({})
    }) as InstanceType<typeof ProviderSettings>

    expect(
      presenter.getCapabilitySnapshot({ providerId: 'new-api', modelId: 'gemini-image' })
        .mediaSettings
    ).toEqual({ image: false, video: false })
    const draft = presenter.getCapabilitySnapshot({
      providerId: 'new-api',
      modelId: 'gemini-image',
      routeOverride: { endpointType: 'image-generation', type: ModelType.ImageGeneration }
    })
    expect(draft.mediaSettings).toEqual({ image: true, video: false })
    expect(draft.identity.providerId).toBe('google')
    expect(storedRoute.endpointType).toBe('gemini')
  })

  it('resolves a draft route when reading a model config', async () => {
    const { ProviderSettings } = await loadProviderSettings()
    const { ModelConfigHelper } = await import('../../../src/main/provider/modelConfig')
    const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
      providerHelper: {
        getProviderById: () => ({ id: 'new-api', apiType: 'new-api' })
      },
      providerModelHelper: {
        getProviderModel: () => undefined,
        getProviderModelRouteMetadata: () => undefined
      },
      modelConfigHelper: new ModelConfigHelper()
    }) as InstanceType<typeof ProviderSettings>

    expect(presenter.getModelConfig('route-test-model', 'new-api')).toMatchObject({
      contextLength: 1_000_000,
      maxTokens: 32_000
    })
    expect(
      presenter.getModelConfig('route-test-model', 'new-api', undefined, undefined, {
        endpointType: 'anthropic' as const
      })
    ).toMatchObject({
      contextLength: 200_000,
      maxTokens: 32_000
    })
  })

  it.each([
    ['provider-listed', 'xK9fQ2mZ', 'provider'],
    ['manually added', 'xK9fQ2mZ', 'custom'],
    ['user-configured', 'xK9fQ2mZ', 'config'],
    ['provider-listed', 'lowercase-provider', 'provider'],
    ['manually added', 'lowercase-provider', 'custom'],
    ['user-configured', 'lowercase-provider', 'config']
  ] as const)(
    'resolves a %s model stored under provider ID %s for cross-agent assignment',
    async (_label, providerId, source) => {
      const { ProviderSettings, modelCapabilities } = await loadProviderSettings()
      const { SessionAssignmentPolicy } = await import('../../../src/main/session/assignmentPolicy')
      vi.spyOn(modelCapabilities, 'getProviderCapabilityModelMatch').mockReturnValue(undefined)
      const stored = { provider: new Map(), custom: new Map(), config: new Map() }
      stored[source].set(providerId, [{ id: 'my-local-model', name: 'My Local Model' }])
      const hasUserConfig = (mid: string, pid: string) =>
        (stored.config.get(pid) ?? []).some((model) => model.id === mid)
      const findModel = (pid: string, mid: string) =>
        [...(stored.custom.get(pid) ?? []), ...(stored.provider.get(pid) ?? [])].find(
          (model) => model.id === mid
        )
      const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
        modelConfigHelper: { hasUserConfig: vi.fn(hasUserConfig) },
        providerModelHelper: {
          getProviderModel: vi.fn(findModel),
          getProviderModels: vi.fn((pid: string) => stored.provider.get(pid) ?? []),
          getCustomModels: vi.fn((pid: string) => stored.custom.get(pid) ?? [])
        }
      }) as InstanceType<typeof ProviderSettings>

      expect(presenter.isKnownModel(providerId, 'my-local-model')).toBe(true)
      expect(presenter.isKnownModel(providerId, 'missing-model')).toBe(false)

      const policy = new SessionAssignmentPolicy(
        { resolveAgent: (id: string) => ({ id, kind: 'deepchat' as const }) },
        {
          getDefaultModel: () => ({ providerId: 'openai', modelId: 'gpt-4' }),
          getDefaultProjectPath: () => null,
          resolveDeepChatAgentConfig: async () => ({
            defaultModelPreset: { providerId, modelId: 'my-local-model' }
          }),
          isModelAvailable: (pid: string, mid: string) => presenter.isKnownModel(pid, mid)
        } as any
      )
      await expect(
        policy.resolveSubagentAssignment({
          agentId: 'agent-b',
          parentAgentId: 'agent-a',
          projectDir: '/repo',
          providerId: 'openai',
          modelId: 'gpt-4'
        })
      ).resolves.toMatchObject({ providerId, modelId: 'my-local-model' })
    }
  )

  it('does not advertise DeepSeek search without a native provider implementation', async () => {
    const { ProviderSettings } = await loadProviderSettings()
    const provider = {
      id: 'deepseek',
      apiType: 'deepseek',
      baseUrl: 'https://api.deepseek.com/v1'
    }
    const identity = {
      providerId: 'deepseek',
      requestModelId: 'deepseek-v4-flash',
      catalogMatched: false as const,
      catalogModelId: null
    }
    const presenter = Object.assign(Object.create(ProviderSettings.prototype), {
      providerHelper: {
        getProviderById: vi.fn(() => provider)
      },
      resolveCapabilityIdentityFromRoute: vi.fn(() => identity),
      resolveCapabilityRouteWithProvider: vi.fn(() => null),
      getModelRouteConfig: vi.fn(() => ({})),
      getModelConfig: vi.fn().mockReturnValue({ reasoning: false })
    }) as InstanceType<typeof ProviderSettings>

    expect(
      presenter.getCapabilitySnapshot({
        providerId: 'deepseek',
        modelId: 'deepseek-v4-flash'
      })
    ).toMatchObject({ supportsSearch: false })

    provider.baseUrl = 'https://relay.example.com/v1'
    expect(
      presenter.getCapabilitySnapshot({
        providerId: 'deepseek',
        modelId: 'deepseek-v4-flash'
      })
    ).not.toHaveProperty('searchExecution')
  })
})
