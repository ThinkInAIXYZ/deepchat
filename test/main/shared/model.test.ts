import { describe, expect, it } from 'vitest'
import {
  ModelType,
  resolveNewApiModelTypeFromMetadata,
  resolveNewApiEndpointTypeFromRoute,
  resolveNewApiSelectableEndpointTypes,
  shouldUseAnthropicClaudeRouteFromSupportedEndpoints
} from '@shared/model'
import { resolveMediaSettingsCapabilities } from '@/provider/mediaCapabilities'

describe('new-api route helpers', () => {
  it.each(['gpt-4o-all', 'gpt-4o-image'])(
    'preserves explicit chat routes for aggregator alias %s',
    (modelId) => {
      expect(
        resolveNewApiSelectableEndpointTypes(['openai-response'], modelId, { type: ModelType.Chat })
      ).toContain('openai-response')
    }
  )

  it.each(['gpt-4o-all', 'gpt-4o-image', 'dall-e-3', 'gpt-image-1'])(
    'projects the OpenAI image compatibility model %s consistently',
    (modelId) => {
      expect(resolveNewApiModelTypeFromMetadata([], modelId, undefined)).toBe(
        ModelType.ImageGeneration
      )
      expect(resolveMediaSettingsCapabilities('openai-compatible', modelId, {}).image).toBe(true)
      expect(resolveMediaSettingsCapabilities('gemini', modelId, {}).image).toBe(false)
      expect(resolveNewApiModelTypeFromMetadata([], modelId, 'chat')).toBe(ModelType.Chat)
      expect(resolveNewApiEndpointTypeFromRoute({ endpointType: 'gemini' }, modelId)).toBe('gemini')
    }
  )

  it.each(['gpt-4o', 'gpt-4o-image-chat', 'not-gpt-image-2'])(
    'does not infer image from %s',
    (modelId) => {
      expect(resolveNewApiModelTypeFromMetadata([], modelId, undefined)).toBeUndefined()
      expect(resolveMediaSettingsCapabilities('openai-compatible', modelId, {}).image).toBe(false)
    }
  )

  it('only enables the Claude anthropic default route when supported endpoints include anthropic and a chat fallback', () => {
    expect(
      shouldUseAnthropicClaudeRouteFromSupportedEndpoints(
        {
          supportedEndpointTypes: ['openai-response', 'anthropic'],
          type: ModelType.Chat
        },
        'claude-opus-4-7'
      )
    ).toBe(true)

    expect(
      shouldUseAnthropicClaudeRouteFromSupportedEndpoints(
        {
          supportedEndpointTypes: ['openai-response', 'anthropic'],
          type: ModelType.Chat
        },
        'gpt-5.4'
      )
    ).toBe(false)

    expect(
      shouldUseAnthropicClaudeRouteFromSupportedEndpoints(
        {
          supportedEndpointTypes: ['anthropic', 'image-generation'],
          type: ModelType.ImageGeneration
        },
        'claude-image'
      )
    ).toBe(false)
  })
})
