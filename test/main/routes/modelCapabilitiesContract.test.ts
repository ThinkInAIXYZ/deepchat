import { describe, expect, it } from 'vitest'

import { ModelCapabilitiesSchema } from '@shared/contracts/domainSchemas'

const createValidCapabilities = () => ({
  mediaSettings: { image: false, video: false },
  identity: {
    providerId: 'openai',
    requestModelId: 'gpt-5.4',
    catalogMatched: true as const,
    catalogModelId: 'gpt-5.4'
  },
  requestPolicy: {
    temperature: { mode: 'passthrough' as const },
    topP: { mode: 'passthrough' as const },
    reasoning: { mode: 'passthrough' as const }
  },
  supportsAudioInput: false,
  supportsReasoning: true,
  reasoningPortrait: null,
  thinkingBudgetRange: {},
  supportsSearch: true,
  searchDefaults: {},
  supportsTemperatureControl: true,
  temperatureCapability: null,
  supportsReasoningEffort: true,
  reasoningEffortDefault: 'medium' as const,
  supportsVerbosity: true,
  verbosityDefault: 'medium' as const
})

describe('ModelCapabilitiesSchema', () => {
  it.each([
    'mediaSettings',
    'supportsAudioInput',
    'supportsReasoning',
    'supportsSearch',
    'supportsTemperatureControl',
    'thinkingBudgetRange',
    'searchDefaults'
  ] as const)('rejects null for resolved field %s', (field) => {
    expect(() =>
      ModelCapabilitiesSchema.parse({
        ...createValidCapabilities(),
        [field]: null
      })
    ).toThrow()
  })
})
