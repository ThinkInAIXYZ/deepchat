import { expect, it, vi } from 'vitest'
import { DimAuxiliaryModels, dimAuxiliaryRequest } from '@/agent/dim/auxiliaryModels'

it('preserves system text, image bytes and tool call identities in the native message contract', () => {
  expect(
    dimAuxiliaryRequest([
      { role: 'system', content: 'product instructions' },
      {
        role: 'user',
        content: [
          { type: 'text', text: 'question' },
          { type: 'image_url', image_url: { url: 'data:image/png;base64,cG5n' } },
          { type: 'input_audio', input_audio: { data: 'AQID', media_type: 'Audio/WAV' } }
        ]
      },
      {
        role: 'assistant',
        tool_calls: [
          {
            id: 'call',
            type: 'function',
            function: { name: 'lookup', arguments: '{"key":"value"}' }
          }
        ]
      },
      { role: 'tool', tool_call_id: 'call', content: 'answer' }
    ])
  ).toEqual({
    system: 'product instructions',
    messages: [
      {
        role: 'user',
        content: [
          { type: 'text', text: 'question' },
          { type: 'image', source: { type: 'base64', mediaType: 'image/png', data: 'cG5n' } },
          { type: 'image', source: { type: 'base64', mediaType: 'audio/wav', data: 'AQID' } }
        ]
      },
      {
        role: 'assistant',
        content: [{ type: 'tool_use', id: 'call', name: 'lookup', input: { key: 'value' } }]
      },
      {
        role: 'tool_result',
        content: [
          { type: 'tool_result', tool_use_id: 'call', content: [{ type: 'text', text: 'answer' }] }
        ]
      }
    ]
  })
})

it('keeps admission cancellation from reaching Rust inference and preserves configured defaults', async () => {
  const abort = new AbortController()
  const complete = vi.fn(async () => ({ text: 'native', stopReason: 'end_turn' as const }))
  const model = { providerId: 'native-provider', modelId: 'model' }
  const admit = vi.fn(async () => {
    abort.abort(new Error('cancel admission'))
    return model
  })
  const auxiliary = new DimAuxiliaryModels({
    models: { admit },
    bridge: { complete },
    parameters: () => ({ temperature: 0.2, maxTokens: 100 })
  })
  const input = {
    providerId: 'provider',
    modelId: 'model',
    messages: [{ role: 'user' as const, content: 'prompt' }],
    parameters: { temperature: undefined, maxTokens: 80 }
  }
  await expect(auxiliary.complete({ ...input, signal: abort.signal })).rejects.toThrow(
    'cancel admission'
  )
  expect(complete).not.toHaveBeenCalled()
  admit.mockResolvedValue(model)
  await auxiliary.complete(input)
  expect(complete).toHaveBeenCalledWith(model, expect.any(Object), undefined, {
    temperature: 0.2,
    maxTokens: 80
  })
})

it('blocks a truncated audio preparation before the Agent receives incomplete evidence', async () => {
  const complete = vi
    .fn()
    .mockResolvedValue({ text: 'partial transcript', stopReason: 'max_tokens' })
  const auxiliary = new DimAuxiliaryModels({
    models: { admit: async () => ({ providerId: 'native', modelId: 'audio' }) },
    bridge: { complete }
  })
  await expect(
    auxiliary.audioEvidence(
      'provider',
      'audio',
      { type: 'input_audio', input_audio: { data: 'AQID', media_type: 'audio/wav' } },
      'What was said?'
    )
  ).rejects.toThrow('exceeded the model output allowance')
})

it('validates draft credentials without a sampling override', async () => {
  const complete = vi.fn(async () => ({ text: 'checked', stopReason: 'end_turn' as const }))
  const admit = vi.fn(async (providerId: string, modelId: string) => ({ providerId, modelId }))
  const auxiliary = new DimAuxiliaryModels({
    models: { admit, withDraft: async (_provider, run) => run({ admit } as never) },
    bridge: { complete }
  })
  await auxiliary.completeDraft({ id: 'anthropic' } as never, 'claude-sonnet-5-5', 'Hello')
  expect(complete).toHaveBeenCalledWith(
    { providerId: 'anthropic', modelId: 'claude-sonnet-5-5' },
    expect.any(Object),
    undefined,
    { maxTokens: 16 }
  )
})

it('routes auxiliary sampling parameters through the model capability restriction', async () => {
  const complete = vi.fn(async () => ({ text: 'native', stopReason: 'end_turn' as const }))
  const model = { providerId: 'native-provider', modelId: 'fixture' }
  const restrictParameters = vi.fn((providerId: string, modelId: string, parameters: never) => {
    expect(providerId).toBe('openrouter')
    expect(modelId).toBe('anthropic/claude-sonnet-5.5')
    const {
      temperature: _temperature,
      topP: _topP,
      ...rest
    } = parameters as Record<string, unknown>
    return rest
  })
  const auxiliary = new DimAuxiliaryModels({
    models: { admit: async () => model, restrictParameters: restrictParameters as never },
    bridge: { complete },
    parameters: () => ({ temperature: 0.7, topP: 0.9, maxTokens: 100 })
  })
  await auxiliary.complete({
    providerId: 'openrouter',
    modelId: 'anthropic/claude-sonnet-5.5',
    messages: [{ role: 'user', content: 'prompt' }],
    parameters: { temperature: 0 }
  })
  expect(restrictParameters).toHaveBeenCalledOnce()
  const parameters = complete.mock.calls[0][3] as Record<string, unknown>
  expect(parameters).toEqual({ maxTokens: 100 })
  expect(parameters).not.toHaveProperty('temperature')
  expect(parameters).not.toHaveProperty('topP')
})
