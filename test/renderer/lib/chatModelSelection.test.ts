import { describe, expect, it } from 'vitest'
import type { RENDERER_MODEL_META } from '@shared/types/provider'
import { resolveSamplingChatModel } from '@/lib/chatModelSelection'

const makeModel = (
  id: string,
  providerId: string,
  options?: { vision?: boolean }
): RENDERER_MODEL_META => ({
  id,
  name: id,
  group: 'default',
  providerId,
  vision: options?.vision ?? false
})

describe('chatModelSelection', () => {
  it('keeps sampling on the same provider when vision is required but the preferred model is ineligible', () => {
    const result = resolveSamplingChatModel({
      modelGroups: [
        {
          providerId: 'openai',
          models: [
            makeModel('gpt-4.1', 'openai', { vision: false }),
            makeModel('gpt-4o', 'openai', { vision: true })
          ]
        },
        {
          providerId: 'anthropic',
          models: [makeModel('claude-sonnet', 'anthropic', { vision: true })]
        }
      ],
      requiresVision: true,
      selections: [{ providerId: 'openai', modelId: 'gpt-4.1' }]
    })

    expect(result?.providerId).toBe('openai')
    expect(result?.model.id).toBe('gpt-4o')
  })
})
