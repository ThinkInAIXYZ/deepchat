import { describe, expect, it, vi } from 'vitest'

vi.mock('electron', async () => {
  const { join } = await import('node:path')
  const { tmpdir } = await import('node:os')
  const { rmSync } = await import('node:fs')
  const userDataDir = join(tmpdir(), `deepchat-vitest-userdata-${process.pid}`)
  process.on('exit', () => {
    try {
      rmSync(userDataDir, { recursive: true, force: true })
    } catch {}
  })
  const electronModuleMock = {
    app: {
      getName: vi.fn(() => 'DeepChat'),
      getPath: vi.fn((type: string) => (type === 'userData' ? userDataDir : '/mock/path')),
      getVersion: vi.fn(() => '0.0.0-test'),
      getLocale: vi.fn(() => 'en-US')
    },
    ipcMain: {
      on: vi.fn(),
      handle: vi.fn(),
      removeHandler: vi.fn()
    }
  }
  return { ...electronModuleMock, default: electronModuleMock }
})

const state = vi.hoisted(() => ({
  mockDb: {
    providers: {
      moonshot: {
        id: 'moonshot',
        models: [
          {
            id: 'kimi-k3',
            temperature: false,
            reasoning: {
              supported: true,
              default: true
            },
            extra_capabilities: {
              reasoning: {
                supported: true,
                interleaved: true,
                summaries: true,
                visibility: 'summary',
                continuation: ['thinking_blocks']
              }
            }
          }
        ]
      },
      aihubmix: {
        id: 'aihubmix',
        models: [
          {
            id: 'kimi-k3',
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
            id: 'coding-kimi-k3',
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
          { id: 'ambiguous-model', temperature: true },
          {
            id: 'consensus-model',
            temperature: true,
            tool_call: true,
            limit: { context: 100000, output: 8000 }
          },
          { id: 'gpt-5', temperature: true }
        ]
      },
      llmgateway: {
        id: 'llmgateway',
        models: [
          { id: 'kimi-k3', temperature: false },
          { id: 'ambiguous-model', temperature: false },
          { id: 'hunyuan-ambiguous', reasoning: { supported: true } },
          {
            id: 'consensus-model',
            temperature: true,
            tool_call: true,
            limit: { context: 100000, output: 8000 }
          }
        ]
      },
      mirror: {
        id: 'mirror',
        models: [
          { id: 'hunyuan-ambiguous', reasoning: { supported: false }, temperature: false },
          {
            id: 'consensus-model',
            temperature: false,
            tool_call: true,
            limit: { context: 200000, output: 16000 }
          }
        ]
      },
      anthropic: {
        id: 'anthropic',
        models: [
          {
            id: 'claude-opus-4-7',
            temperature: false,
            reasoning: {
              supported: true,
              default: true
            }
          },
          {
            id: 'minimax-m3',
            temperature: false,
            reasoning: {
              supported: true,
              default: true
            }
          },
          {
            id: 'claude-sonnet-5-5',
            reasoning: {
              supported: true,
              default: true
            }
          }
        ]
      },
      openrouter: {
        id: 'openrouter',
        models: [
          {
            id: 'anthropic/claude-opus-4-7',
            temperature: true,
            reasoning: {
              supported: true,
              default: true
            }
          }
        ]
      },
      google: {
        id: 'google',
        models: [{ id: 'gemini-3.5-pro', temperature: true }]
      },
      zhipuai: {
        id: 'zhipuai',
        models: [
          {
            id: 'glm-4.7',
            temperature: true,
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
          }
        ]
      },
      minimax: {
        id: 'minimax',
        models: [
          {
            id: 'MiniMax-M2',
            temperature: true,
            reasoning: { supported: true, default: true }
          },
          {
            id: 'MiniMax-M3',
            temperature: true,
            reasoning: { supported: true, default: true }
          }
        ]
      },
      stepfun: {
        id: 'stepfun',
        models: [
          {
            id: 'step-3.5-flash',
            temperature: true,
            reasoning: { supported: true, default: true }
          }
        ]
      },
      mistral: {
        id: 'mistral',
        models: [{ id: 'mistral-large-latest', temperature: true }]
      },
      cohere: {
        id: 'cohere',
        models: [{ id: 'command-r-plus-08-2024', temperature: true }]
      },
      openai: {
        id: 'openai',
        models: [
          {
            id: 'gpt-5',
            temperature: false,
            reasoning: { supported: true, default: true },
            extra_capabilities: {
              reasoning: {
                supported: true,
                mode: 'effort',
                effort: 'medium',
                effort_options: ['minimal', 'low', 'medium', 'high']
              }
            }
          },
          {
            id: 'o3',
            temperature: false,
            reasoning: { supported: true, default: true },
            extra_capabilities: {
              reasoning: {
                supported: true,
                mode: 'effort',
                effort: 'medium',
                effort_options: ['low', 'medium', 'high']
              }
            }
          },
          {
            id: 'owner-routed-model',
            temperature: false
          }
        ]
      },
      xai: {
        id: 'xai',
        models: [{ id: 'owner-routed-model', temperature: true }]
      },
      'sole-provider': {
        id: 'sole-provider',
        models: [{ id: 'only-once', temperature: false }]
      }
    }
  }
}))

vi.mock('../../../src/main/provider/providerDbLoader', () => ({
  providerDbLoader: {
    getDb: () => state.mockDb,
    subscribeCatalogChanges: vi.fn()
  }
}))

import {
  buildResolvedCapabilitySnapshot,
  resolveCapabilityFamilyHint,
  resolveCapabilityIdentity
} from '../../../src/main/provider/capabilityIdentity'
import { ProviderSettings } from '../../../src/main/provider/settings'
import { modelCapabilities } from '../../../src/main/provider/modelCapabilities'

describe('capability identity resolution', () => {
  it.each(['openai', 'openai-response'] as const)(
    'projects exclusive token budgets only onto a sendable route: %s',
    (endpointType) => {
      const original = modelCapabilities.getCatalogCapabilitySnapshot('moonshot', 'kimi-k3')
      const spy = vi.spyOn(modelCapabilities, 'getCatalogCapabilitySnapshot').mockReturnValue({
        ...original,
        reasoningPortrait: {
          supported: true,
          mode: 'effort',
          effort: 'xhigh',
          effortOptions: ['none', 'low', 'medium', 'xhigh'],
          budgetExclusiveWithEffort: true,
          budget: { min: 0, max: 262144 }
        },
        thinkingBudgetRange: { min: 0, max: 262144 }
      })
      try {
        const settings = Object.create(ProviderSettings.prototype) as ProviderSettings
        Object.assign(settings, {
          providerHelper: { getProviderById: () => ({ id: 'new-api', apiType: 'new-api' }) },
          resolveCapabilityRouteWithProvider: () => ({ endpointType }),
          resolveCapabilityIdentityFromRoute: () => ({
            providerId: 'moonshot',
            requestModelId: 'qwen3.8-max',
            catalogMatched: true,
            catalogModelId: 'kimi-k3'
          }),
          getModelRouteConfig: () => ({ endpointType })
        })
        const snapshot = settings.getCapabilitySnapshot({
          providerId: 'new-api',
          modelId: 'qwen3.8-max'
        })
        expect(snapshot.reasoningPortrait?.budgetExclusiveWithEffort).toBe(true)
        expect(snapshot.reasoningPortrait?.budget).toEqual(
          endpointType === 'openai' ? { min: 0, max: 262144 } : undefined
        )
        expect(snapshot.thinkingBudgetRange).toEqual(
          endpointType === 'openai' ? { min: 0, max: 262144 } : {}
        )
      } finally {
        spy.mockRestore()
      }
    }
  )

  it('applies ZenMux and OpenCode Go route overrides in the main-process resolver', () => {
    const zenmuxIdentity = resolveCapabilityIdentity({
      providerId: 'zenmux',
      modelId: 'anthropic/claude-opus-4-7'
    })
    expect(zenmuxIdentity).toMatchObject({
      providerId: 'anthropic'
    })
    expect(buildResolvedCapabilitySnapshot(zenmuxIdentity).requestPolicy.topP).toEqual({
      mode: 'omit'
    })
    expect(
      resolveCapabilityIdentity({
        providerId: 'opencode-go',
        modelId: 'minimax-m3'
      })
    ).toMatchObject({
      providerId: 'anthropic'
    })
  })

  it('uses explicit OpenRouter negative sampling facts without inferring positive support', () => {
    const identity = resolveCapabilityIdentity({
      providerId: 'openrouter',
      modelId: 'anthropic/claude-sonnet-5.5'
    })
    expect(identity).toMatchObject({ providerId: 'anthropic' })

    const negative = buildResolvedCapabilitySnapshot(identity, {
      temperatureCapability: false,
      topPCapability: false
    })
    expect(negative.temperatureCapability).toBe(false)
    expect(negative.supportsTemperatureControl).toBe(false)
    expect(negative.requestPolicy).toMatchObject({
      temperature: { mode: 'omit' },
      topP: { mode: 'omit' }
    })

    const temperatureOnly = buildResolvedCapabilitySnapshot(identity, {
      temperatureCapability: false
    })
    expect(temperatureOnly.requestPolicy).toMatchObject({
      temperature: { mode: 'omit' },
      topP: { mode: 'passthrough' }
    })

    const topPOnly = buildResolvedCapabilitySnapshot(identity, {
      topPCapability: false
    })
    expect(topPOnly.requestPolicy).toMatchObject({
      temperature: { mode: 'passthrough' },
      topP: { mode: 'omit' }
    })

    const unknown = buildResolvedCapabilitySnapshot(identity, {
      temperatureCapability: true,
      topPCapability: true
    })
    expect(unknown.temperatureCapability).not.toBe(false)
    expect(unknown.requestPolicy).toMatchObject({
      temperature: { mode: 'passthrough' },
      topP: { mode: 'passthrough' }
    })
  })

  it('treats the Kimi K3.1 family as non-adjustable without a catalog flag', () => {
    for (const [providerId, modelId] of [
      ['aihubmix', 'kimi-k3.1-pro'],
      ['aihubmix', 'coding-kimi-k3.1-pro-highspeed'],
      ['openrouter', 'moonshotai/kimi-k3.1-pro'],
      ['custom-relay', 'kimi-k3.1-pro']
    ] as const) {
      const snapshot = buildResolvedCapabilitySnapshot(
        resolveCapabilityIdentity({ providerId, modelId })
      )
      expect(snapshot).toMatchObject({
        temperatureCapability: false,
        supportsTemperatureControl: false,
        requestPolicy: {
          temperature: { mode: 'omit' },
          topP: { mode: 'omit' }
        }
      })
    }
  })

  it('does not choose an ambiguous global model by provider iteration order', () => {
    expect(
      resolveCapabilityIdentity({
        providerId: 'custom-relay',
        modelId: 'ambiguous-model'
      })
    ).toEqual({
      providerId: 'custom-relay',
      requestModelId: 'ambiguous-model',
      catalogMatched: false,
      catalogModelId: null
    })

    expect(
      resolveCapabilityIdentity({
        providerId: 'custom-relay',
        modelId: 'only-once'
      })
    ).toEqual({
      providerId: 'sole-provider',
      requestModelId: 'only-once',
      catalogMatched: true,
      catalogModelId: 'only-once'
    })

    expect(
      resolveCapabilityIdentity({
        providerId: 'new-api',
        modelId: 'hunyuan-ambiguous',
        endpointType: 'openai'
      })
    ).toEqual({
      providerId: 'openai',
      requestModelId: 'hunyuan-ambiguous',
      catalogMatched: false,
      catalogModelId: null
    })
  })

  it('resolves authoritative model origins without selecting an arbitrary mirror', () => {
    expect(
      resolveCapabilityIdentity({
        providerId: 'new-api',
        modelId: 'z-ai/glm_4.7',
        endpointType: 'openai'
      })
    ).toEqual({
      providerId: 'zhipuai',
      requestModelId: 'z-ai/glm_4.7',
      catalogMatched: true,
      catalogModelId: 'glm-4.7'
    })

    expect(
      resolveCapabilityIdentity({
        providerId: 'new-api',
        modelId: 'minimax-m2',
        endpointType: 'openai'
      })
    ).toEqual({
      providerId: 'minimax',
      requestModelId: 'minimax-m2',
      catalogMatched: true,
      catalogModelId: 'minimax-m2'
    })

    const gptOssIdentity = resolveCapabilityIdentity({
      providerId: 'new-api',
      modelId: 'gpt-oss-120b',
      endpointType: 'openai'
    })
    expect(gptOssIdentity).toEqual({
      providerId: 'openai',
      requestModelId: 'gpt-oss-120b',
      catalogMatched: false,
      catalogModelId: null
    })
    expect(buildResolvedCapabilitySnapshot(gptOssIdentity)).toMatchObject({
      supportsReasoning: true,
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true
      },
      temperatureCapability: undefined
    })

    for (const [modelId, providerId, catalogModelId] of [
      ['step-3.5-flash', 'stepfun', 'step-3.5-flash'],
      ['mistralai/mistral-large-latest', 'mistral', 'mistral-large-latest'],
      ['cohere/command-r-plus-08-2024', 'cohere', 'command-r-plus-08-2024']
    ] as const) {
      expect(
        resolveCapabilityIdentity({
          providerId: 'new-api',
          modelId,
          endpointType: 'openai'
        })
      ).toMatchObject({
        providerId,
        catalogMatched: true,
        catalogModelId
      })
    }
  })

  it.each(['gpt-5', 'o3'])(
    'keeps effort model %s hidden through explicit temperature capability',
    (modelId) => {
      const identity = resolveCapabilityIdentity({
        providerId: 'openai',
        modelId
      })

      expect(buildResolvedCapabilitySnapshot(identity)).toMatchObject({
        temperatureCapability: false,
        requestPolicy: {
          temperature: { mode: 'omit' }
        },
        supportsReasoningEffort: true
      })
    }
  )

  it('uses stored reasoning for state-dependent fixed policy unless a draft overrides it', () => {
    const providerSettings = Object.create(ProviderSettings.prototype) as ProviderSettings
    const identity = {
      providerId: 'moonshot',
      requestModelId: 'kimi-k2.6',
      catalogMatched: false as const,
      catalogModelId: null
    }
    const resolveIdentity = vi.fn(() => identity)
    const getModelConfig = vi.fn(() => ({ reasoning: true }))

    Object.assign(providerSettings as object, {
      resolveCapabilityIdentityFromRoute: resolveIdentity,
      resolveCapabilityRouteWithProvider: vi.fn(() => null),
      getModelRouteConfig: vi.fn(() => ({})),
      getModelConfig
    })

    expect(
      providerSettings.getCapabilitySnapshot({
        providerId: 'new-api',
        modelId: 'kimi-k2.6'
      }).requestPolicy.temperature
    ).toEqual({ mode: 'fixed', value: 1 })
    expect(getModelConfig).toHaveBeenCalledWith('kimi-k2.6', 'new-api', identity)

    expect(
      providerSettings.getCapabilitySnapshot({
        providerId: 'new-api',
        modelId: 'kimi-k2.6',
        reasoningEnabled: false
      }).requestPolicy.temperature
    ).toEqual({ mode: 'fixed', value: 0.6 })
    expect(getModelConfig).toHaveBeenCalledTimes(1)

    expect(
      providerSettings.getCapabilitySnapshot({
        providerId: 'new-api',
        modelId: 'kimi-k2.6',
        resolvedModelConfig: {
          endpointType: 'openai',
          reasoning: false
        }
      }).requestPolicy.temperature
    ).toEqual({ mode: 'fixed', value: 0.6 })
    expect(getModelConfig).toHaveBeenCalledTimes(1)
  })

  it.each([
    'getCapabilityProviderId',
    'supportsReasoningCapability',
    'getReasoningPortrait',
    'getThinkingBudgetRange',
    'getTemperatureCapability',
    'supportsTemperatureControl',
    'supportsSearchCapability',
    'getSearchDefaults',
    'supportsReasoningEffortCapability',
    'getReasoningEffortDefault',
    'supportsVerbosityCapability',
    'getVerbosityDefault'
  ])('does not expose retired capability projection %s', (methodName) => {
    expect(ProviderSettings.prototype).not.toHaveProperty(methodName)
  })

  it('keeps Phase 1 narrow and transport fallback internal to identity resolution', () => {
    expect(resolveCapabilityFamilyHint('claude-opus-4-7')).toBe('anthropic')
    expect(resolveCapabilityFamilyHint('proxy-model', 'Google Gemini')).toBe('gemini')
    expect(resolveCapabilityFamilyHint('kimi-k3', 'Moonshot')).toBeUndefined()
    expect(
      resolveCapabilityIdentity({
        providerId: 'new-api',
        modelId: 'unknown-gemini-model',
        endpointType: 'gemini'
      })
    ).toMatchObject({
      providerId: 'google',
      catalogMatched: false
    })
    expect(
      resolveCapabilityIdentity({
        providerId: 'custom-relay',
        modelId: 'unknown-model'
      })
    ).toMatchObject({
      providerId: 'custom-relay',
      catalogMatched: false
    })
  })
})
